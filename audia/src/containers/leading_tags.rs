//! ID3v2 tags in front of the sound. Some programs write a wrong size into their header, and damage changes it, so what is behind the place that it tells is looked at.

use alloc::vec::Vec;
use core::ops::Range;

use super::{
    ContainerFormat,
    foreign_tags::{ID3V2_FOOTER_FLAG, ID3V2_HEADER_BYTES, id3v2_bytes},
    format::DETECT_BYTES,
};
use crate::{error::Result, input::Input};

/// No file has so many; those behind are skipped without a look at them.
const MOST_TAGS: usize = 64;
const EXTENDED_HEADER_FLAG: u8 = 0x40;
const SIZE_PLACE: Range<usize> = 6..10;
/// A tag without zeros at its end is looked at more closely.
const PADDING_LOOK: usize = 16;

pub(crate) struct LeadingTag {
    pub(crate) place: Range<u64>,
    /// The header tells another size.
    pub(crate) has_wrong_size: bool,
    #[cfg_attr(
        not(any(feature = "cut", feature = "repair")),
        expect(dead_code, reason = "only for writing")
    )]
    has_footer: bool,
}

pub(crate) struct LeadingTags {
    pub(crate) tags: Vec<LeadingTag>,
    /// Where the sound begins.
    pub(crate) end: u64,
}

impl LeadingTags {
    pub(crate) fn read(input: &mut Input<'_>) -> Result<Self> {
        let mut found = Self {
            tags: Vec::new(),
            end: 0,
        };
        while let Some(header) = Header::parse(input.up_to(found.end, ID3V2_HEADER_BYTES)?) {
            let start = found.end;
            let told = header.told.map(|bytes| start + bytes);
            let real = if found.tags.len() < MOST_TAGS {
                real_end(input, start, header, told)?
            } else {
                None
            };
            let Some(end) = real.or(told) else {
                break;
            };
            found.end = end;
            if found.tags.len() < MOST_TAGS {
                found.tags.push(LeadingTag {
                    place: start..end,
                    has_wrong_size: real.is_some(),
                    has_footer: header.flags & ID3V2_FOOTER_FLAG != 0,
                });
            }
        }
        Ok(found)
    }

    /// Copies the tags with the right sizes, which other programs need to find the sound. Tells the places of those that were wrong.
    #[cfg(any(feature = "cut", feature = "repair"))]
    pub(crate) fn copy(&self, input: &mut Input<'_>, out: &mut crate::output::Output<'_>) -> Result<Vec<u64>> {
        let mut corrected = Vec::new();
        let mut copied = 0;
        for LeadingTag { place, has_footer, .. } in self.tags.iter().filter(|tag| tag.has_wrong_size) {
            let size = place.start + SIZE_PLACE.start as u64;
            out.copy(input, copied..size)?;
            let around = ID3V2_HEADER_BYTES * if *has_footer { 2 } else { 1 };
            let body = (place.end - place.start).saturating_sub(around as u64);
            out.write(&[21, 14, 7, 0].map(|shift| (body >> shift & 0x7f) as u8))?;
            copied = place.start + SIZE_PLACE.end as u64;
            corrected.push(place.start);
        }
        out.copy(input, copied..self.end)?;
        Ok(corrected)
    }
}

#[derive(Clone, Copy)]
struct Header {
    version: u8,
    flags: u8,
    size: [u8; 4],
    /// Length of the whole tag as the header tells it, `None` when it is no such number.
    told: Option<u64>,
}

impl Header {
    fn parse(data: &[u8]) -> Option<Self> {
        let &[b'I', b'D', b'3', version, revision, flags, s3, s2, s1, s0] = data.first_chunk()? else {
            return None;
        };
        let told = id3v2_bytes(data);
        let is_usual = (2..=4).contains(&version) && revision == 0;
        (told.is_some() || is_usual).then_some(Self {
            version,
            flags,
            size: [s3, s2, s1, s0],
            told,
        })
    }
}

/// Where the tag ends when that is another place than the header tells.
fn real_end(input: &mut Input<'_>, start: u64, header: Header, told: Option<u64>) -> Result<Option<u64>> {
    if let Some(told) = told.filter(|&told| told <= input.size())
        && is_known(input, told)?
    {
        // A size that is too large swallows the start of the sound, and behind one that is a little too small the sound is found as well.
        let look = told.saturating_sub(PADDING_LOOK as u64).max(start);
        let is_start = begins(input, told)?;
        if is_start && input.is_zeros(look..told)? {
            return Ok(None);
        }
        let Some(real) = end_of_frames(input, start, header)? else {
            return Ok(None);
        };
        let is_other = real < told || real > told && !is_start && !input.is_zeros(told..real)?;
        return Ok((is_other && begins(input, real)?).then_some(real));
    }
    if told.is_some_and(|told| told == input.size()) {
        return Ok(None);
    }
    if let Some(real) = end_of_frames(input, start, header)?
        && is_known(input, real)?
    {
        return Ok(Some(real));
    }
    // Written without leaving out every eighth bit.
    let plain = start + ID3V2_HEADER_BYTES as u64 + u64::from(u32::from_be_bytes(header.size));
    Ok((plain < input.size() && begins(input, plain)?).then_some(plain))
}

/// Whether sound or another tag comes there.
fn is_known(input: &mut Input<'_>, offset: u64) -> Result<bool> {
    let data = input.up_to(offset, DETECT_BYTES)?;
    Ok(Header::parse(data).is_some() || ContainerFormat::detect(data).is_some())
}

/// The same for sound that begins exactly there.
fn begins(input: &mut Input<'_>, offset: u64) -> Result<bool> {
    let data = input.up_to(offset, DETECT_BYTES)?;
    Ok(Header::parse(data).is_some() || ContainerFormat::begins(data))
}

/// The place behind the last frame of the tag and the zeros that follow it. `None` when it has no frame that could be followed.
fn end_of_frames(input: &mut Input<'_>, start: u64, header: Header) -> Result<Option<u64>> {
    const MOST_FRAMES: usize = 1 << 12;
    const PIECE: usize = 1 << 12;
    let size = input.size();
    let mut offset = start + ID3V2_HEADER_BYTES as u64;
    if header.flags & EXTENDED_HEADER_FLAG != 0 && header.version > 2 {
        let Some(&bytes) = input.up_to(offset, 4)?.first_chunk() else {
            return Ok(None);
        };
        offset += if header.version == 4 {
            seven_bits(bytes)
        } else {
            u64::from(u32::from_be_bytes(bytes)) + 4
        };
    }
    let mut frames = 0;
    while frames < MOST_FRAMES {
        let Some(sizes) = frame_bytes(header.version, input.up_to(offset, FRAME_LOOK)?) else {
            break;
        };
        // Some programs write plain numbers into version 2.4 as well.
        let mut next = None;
        for bytes in sizes {
            let end = offset + bytes;
            if next.is_none() && end <= size && is_behind_frame(header.version, input.up_to(end, FRAME_LOOK)?) {
                next = Some(end);
            }
        }
        // What follows the last frame may be the sound.
        let Some(end) = next.or_else(|| sizes.first().map(|bytes| offset + bytes).filter(|&end| end < size)) else {
            break;
        };
        offset = end;
        frames += 1;
    }
    if frames == 0 {
        return Ok(None);
    }
    if header.version == 4 && header.flags & ID3V2_FOOTER_FLAG != 0 && input.up_to(offset, 3)? == b"3DI" {
        return Ok(Some(offset + ID3V2_HEADER_BYTES as u64));
    }
    while offset < size {
        let data = input.up_to(offset, PIECE)?;
        if let Some(zeros) = data.iter().position(|&byte| byte != 0) {
            return Ok(Some(offset + zeros as u64));
        }
        offset += data.len() as u64;
    }
    Ok(None)
}

const FRAME_LOOK: usize = 10;

fn seven_bits(bytes: [u8; 4]) -> u64 {
    bytes.iter().fold(0, |size, &byte| size << 7 | u64::from(byte & 0x7f))
}

fn is_name(name: &[u8]) -> bool {
    name.iter()
        .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

/// Lengths that the frame at the start of `data` may have, the likely one first.
fn frame_bytes(version: u8, data: &[u8]) -> Option<[u64; 2]> {
    const OLD_HEADER_BYTES: u64 = 6;
    const HEADER_BYTES: u64 = 10;
    if version == 2 {
        let &[a, b, c, s2, s1, s0] = data.first_chunk()?;
        let bytes = OLD_HEADER_BYTES + u64::from(u32::from_be_bytes([0, s2, s1, s0]));
        return is_name(&[a, b, c]).then_some([bytes; 2]);
    }
    let &[a, b, c, d, ref size @ .., _, _] = data.first_chunk::<10>()?;
    let plain = HEADER_BYTES + u64::from(u32::from_be_bytes(*size));
    let bytes = if version == 4 && size.iter().all(|&byte| byte < 0x80) {
        HEADER_BYTES + seven_bits(*size)
    } else {
        plain
    };
    is_name(&[a, b, c, d]).then_some([bytes, plain])
}

/// Whether the tag goes on here, with a frame or with zeros.
fn is_behind_frame(version: u8, data: &[u8]) -> bool {
    data.first() == Some(&0) || frame_bytes(version, data).is_some()
}
