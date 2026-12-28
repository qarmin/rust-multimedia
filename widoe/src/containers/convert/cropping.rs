//! Showing less of the pictures of H.264 and HEVC without encoding them again: their sequence parameter sets tell how
//! many samples at each side are not to be shown. ITU-T H.264 section 7.4.2.1.1, ITU-T H.265 section 7.4.3.2.1.

use std::borrow::Cow;

use crate::{
    codecs::{
        h264_sequence::H264Sequence,
        hevc_sequence::HevcSequence,
        order::{framing_of, units_of_record},
        sets::{escape, unescaped},
    },
    decoders::common::nal::{Framing, NalUnits},
    error::{Error, Result},
    media::VideoCodec,
    pictures::Crop,
};

/// Bytes of the lengths in front of the units of a record.
const RECORD_LENGTH_BYTES: usize = 2;
/// Header and profile in H.264, the header in HEVC. What follows is read as bits.
const BYTES_BEFORE_BITS: usize = 2;

/// What a set tells about the borders of the pictures.
struct Borders {
    /// All samples, also those that are not shown.
    size: (u32, u32),
    /// Samples across and down in a step of the borders.
    step: (u32, u32),
    /// Left, right, top and bottom in steps.
    hidden: [u32; 4],
    /// Where the set tells them, in bits: from the flag that they are there to behind the last one.
    place: (usize, usize),
}

#[derive(Debug, Clone)]
pub(super) struct Cropping {
    codec: VideoCodec,
    /// Of the pictures as they were shown.
    size: (u32, u32),
    pub(super) crop: Crop,
}

fn refused(why: &str) -> Error {
    Error::Unsupported(format!("cropping {why} without encoding it"))
}

fn is_sequence(codec: VideoCodec, unit: &[u8]) -> bool {
    const H264_SEQUENCE: u8 = 7;
    const HEVC_SEQUENCE: u8 = 33;
    unit.first().is_some_and(|&header| {
        if codec == VideoCodec::Hevc {
            header >> 1 & 0x3F == HEVC_SEQUENCE
        } else {
            header & 0x1F == H264_SEQUENCE
        }
    })
}

impl Borders {
    fn read(codec: VideoCodec, unit: &[u8]) -> Option<Self> {
        const BLOCK: u32 = 16;
        const CHROMA_420: u32 = 1;
        const CHROMA_422: u32 = 2;
        let step_of = |chroma| match chroma {
            CHROMA_420 => (2, 2),
            CHROMA_422 => (2, 1),
            _ => (1, 1),
        };
        if codec == VideoCodec::Hevc {
            let read = HevcSequence::read(unit.get(BYTES_BEFORE_BITS..)?)?;
            return Some(Self {
                size: read.size,
                step: step_of(read.chroma),
                hidden: read.crop,
                place: read.crop_place,
            });
        }
        let read = H264Sequence::read(unit.get(1..)?)?;
        let rows = if read.may_have_fields { 2 } else { 1 };
        let step = step_of(read.chroma);
        Some(Self {
            size: (
                read.blocks.0.checked_mul(BLOCK)?,
                read.blocks.1.checked_mul(BLOCK * rows)?,
            ),
            step: (step.0, step.1 * rows),
            hidden: read.crop,
            place: read.crop_place,
        })
    }

    fn shown_size(&self) -> Option<(u32, u32)> {
        let [left, right, top, bottom] = self.hidden;
        let shown = |all: u32, step: u32, one: u32, other: u32| {
            let hidden = one.checked_add(other)?.checked_mul(step)?;
            all.checked_sub(hidden)
        };
        shown(self.size.0, self.step.0, left, right).zip(shown(self.size.1, self.step.1, top, bottom))
    }

    /// The part around a wanted one that begins and ends at whole steps.
    fn around(&self, wanted: Crop, size: (u32, u32)) -> Option<Crop> {
        let sides = |start: u32, length: u32, all: u32, step: u32| {
            let behind = all.checked_sub(start.checked_add(length)?)?;
            let (start, behind) = (start - start % step, behind - behind % step);
            (length > 0).then_some((start, all - start - behind))
        };
        let (left, width) = sides(wanted.left, wanted.width, size.0, self.step.0)?;
        let (top, height) = sides(wanted.top, wanted.height, size.1, self.step.1)?;
        Some(Crop {
            left,
            top,
            width,
            height,
        })
    }
}

/// The most significant one of each byte first.
fn bits_of(bytes: &[u8]) -> Vec<bool> {
    let bits = |&byte: &u8| (0..u8::BITS).rev().map(move |shift| byte >> shift & 1 == 1);
    bytes.iter().flat_map(bits).collect()
}

/// With zeros at the end up to a whole byte.
fn bytes_of(bits: &[bool]) -> Vec<u8> {
    let byte = |bits: &[bool]| {
        let set = (0..u8::BITS).rev().zip(bits).filter(|&(_, &bit)| bit);
        set.map(|(shift, _)| 1 << shift).sum()
    };
    bits.chunks(8).map(byte).collect()
}

/// `ue(v)`
fn golomb_bits(value: u32) -> impl Iterator<Item = bool> {
    let code = value.saturating_add(1);
    let zeros = code.ilog2();
    let digits = (0..=zeros).rev().map(move |shift| code >> shift & 1 == 1);
    std::iter::repeat_n(false, zeros as usize).chain(digits)
}

/// Puts new units in the place of old ones, which have their lengths in so many bytes in front of them.
fn replace_units(data: &[u8], length_bytes: usize, units: &[(&[u8], Vec<u8>)]) -> Option<Vec<u8>> {
    let mut new = Vec::with_capacity(data.len() + units.len() * RECORD_LENGTH_BYTES);
    let mut copied = 0;
    for (old, unit) in units {
        let start = old.as_ptr().addr() - data.as_ptr().addr();
        let length = data.get(start.checked_sub(length_bytes)?..start)?;
        let told = length.iter().fold(0, |sum, &byte| sum << 8 | usize::from(byte));
        let most = 1_usize.checked_shl(8 * length_bytes as u32).unwrap_or(usize::MAX);
        if told != old.len() || unit.len() >= most {
            return None;
        }
        new.extend_from_slice(data.get(copied..start - length_bytes)?);
        let length = unit.len().to_be_bytes();
        new.extend_from_slice(length.get(length.len() - length_bytes..)?);
        new.extend_from_slice(unit);
        copied = start + old.len();
    }
    new.extend_from_slice(data.get(copied..)?);
    Some(new)
}

impl Cropping {
    /// `size` is that of the pictures as they are shown so far, `record` holds the settings as MP4 keeps them.
    pub(super) fn new(codec: VideoCodec, record: &[u8], size: (u32, u32), wanted: Crop) -> Result<Self> {
        if !matches!(codec, VideoCodec::H264 | VideoCodec::Hevc) {
            return Err(refused(&format!("a video in {codec}")));
        }
        let units = units_of_record(codec, record);
        let first = units.into_iter().find(|unit| is_sequence(codec, unit));
        let borders = first.and_then(|unit| Borders::read(codec, unit));
        let borders = borders.ok_or_else(|| refused("a video without settings that are known"))?;
        let crop = borders
            .around(wanted, size)
            .ok_or_else(|| Error::Unsupported("a crop outside of the picture".to_owned()))?;
        Ok(Self { codec, size, crop })
    }

    /// Another set that shows less.
    fn sequence(&self, unit: &[u8]) -> Result<Vec<u8>> {
        let unknown = || refused("a video without settings that are known");
        let borders = Borders::read(self.codec, unit).ok_or_else(unknown)?;
        if borders.shown_size() != Some(self.size) || borders.around(self.crop, self.size) != Some(self.crop) {
            return Err(refused("a video that changes its size"));
        }
        let [left, right, top, bottom] = borders.hidden;
        let (across, down) = borders.step;
        let behind = (
            self.size.0 - self.crop.left - self.crop.width,
            self.size.1 - self.crop.top - self.crop.height,
        );
        let hidden = [
            left + self.crop.left / across,
            right + behind.0 / across,
            top + self.crop.top / down,
            bottom + behind.1 / down,
        ];
        let (header, rest) = unit.split_at_checked(BYTES_BEFORE_BITS).ok_or_else(unknown)?;
        let mut bits = bits_of(&unescaped(rest));
        // the last one that is set ends the set
        while bits.last() == Some(&false) {
            bits.pop();
        }
        let (start, end) = borders.place;
        if start > end || end > bits.len() {
            return Err(unknown());
        }
        bits.splice(
            start..end,
            std::iter::once(true).chain(hidden.into_iter().flat_map(golomb_bits)),
        );
        let mut new = header.to_vec();
        escape(&bytes_of(&bits), &mut new);
        Ok(new)
    }

    fn replaced<'u>(
        &self,
        data: &'u [u8],
        length_bytes: usize,
        units: impl Iterator<Item = &'u [u8]>,
    ) -> Result<Option<Vec<u8>>> {
        let sequences = units.filter(|unit| is_sequence(self.codec, unit));
        let new: Result<Vec<_>> = sequences.map(|unit| Ok((unit, self.sequence(unit)?))).collect();
        let new = new?;
        if new.is_empty() {
            return Ok(None);
        }
        let data = replace_units(data, length_bytes, &new);
        data.map(Some)
            .ok_or_else(|| refused("a video whose settings do not lie where they should"))
    }

    pub(super) fn record(&self, record: &[u8]) -> Result<Vec<u8>> {
        let units = units_of_record(self.codec, record).into_iter();
        let new = self.replaced(record, RECORD_LENGTH_BYTES, units)?;
        new.ok_or_else(|| refused("a video without settings that are known"))
    }

    /// The packet with the sets in it changed; `record` tells how its units are divided.
    pub(super) fn packet<'a>(&self, data: Cow<'a, [u8]>, record: &[u8]) -> Result<Cow<'a, [u8]>> {
        let framing = framing_of(self.codec, record);
        let Framing::Length(length_bytes) = framing else {
            return Err(refused("a video without lengths of its units"));
        };
        let units = NalUnits::new(&data, framing, 0).flatten().map(|(_, unit)| unit);
        let new = self.replaced(&data, length_bytes, units)?;
        Ok(new.map_or(data, Cow::Owned))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_of_units() {
        let bytes = [0b1010_0110, 0xFF, 0x0F];
        assert_eq!(bytes_of(&bits_of(&bytes)), bytes);
        let numbers: Vec<_> = (0..4).flat_map(golomb_bits).collect();
        assert_eq!(bytes_of(&numbers), [0b1010_0110, 0b0100_0000]);
        let mut escaped = Vec::new();
        escape(&[0, 0, 1, 0, 0, 0, 0, 4], &mut escaped);
        assert_eq!(escaped, [0, 0, 3, 1, 0, 0, 3, 0, 0, 4]);
        assert_eq!(unescaped(&escaped), [0, 0, 1, 0, 0, 0, 0, 4]);
    }

    #[test]
    fn units_get_other_lengths() {
        let data = [0, 2, 5, 6, 0, 1, 7, 9];
        let new = replace_units(&data, 2, &[(&data[2..4], vec![1, 2, 3])]);
        assert_eq!(new.unwrap(), [0, 3, 1, 2, 3, 0, 1, 7, 9]);
        assert_eq!(replace_units(&data, 2, &[(&data[3..4], vec![1])]), None);
    }

    #[test]
    fn a_crop_grows_to_whole_steps() {
        let borders = Borders {
            size: (1920, 1088),
            step: (2, 4),
            hidden: [0, 0, 0, 2],
            place: (0, 0),
        };
        let crop = |left, top, width, height| Crop {
            left,
            top,
            width,
            height,
        };
        assert_eq!(borders.shown_size(), Some((1920, 1080)));
        let size = (1920, 1080);
        assert_eq!(borders.around(crop(3, 6, 100, 1000), size), Some(crop(2, 4, 102, 1004)));
        assert_eq!(borders.around(crop(0, 0, 1921, 10), size), None);
        assert_eq!(borders.around(crop(0, 0, 0, 10), size), None);
        assert_eq!(borders.around(crop(u32::MAX, 0, 2, 10), size), None);
    }
}
