//! DSF and DSDIFF (`.dff`), the files of DSD, whose samples have one bit: chunks with sizes of 64 bits around one piece of sound.

use alloc::{format, vec, vec::Vec};

use super::{
    ContainerFormat,
    blocks::{BlockFile, BlockFormat, Counts, SizeField},
};
use crate::{
    bytes::ByteReader,
    error::{Error, Result},
    input::Input,
    media::{Codec, DsdLayout, Endian},
    problem::{Problem, Problems},
    samples::{Channels, Speakers},
};

/// Of the first chunk, with its name and this size.
pub(crate) const DSF_HEADER_BYTES: u64 = 28;
/// Place of the size of the whole file, which is followed by the place of the tag.
pub(crate) const DSF_SIZES: u64 = 12;
/// Name, size and form.
pub(crate) const DFF_HEADER_BYTES: u64 = 16;
/// Name and size.
pub(crate) const CHUNK_HEADER_BYTES: usize = 12;
const SIZE_BYTES: u8 = 8;
/// Place of the size in a chunk.
const SIZE: u64 = 4;
const MAX_CHUNKS: usize = 1 << 12;
/// All of the chunks that describe the sound.
const MAX_DESCRIPTION_BYTES: u64 = 1 << 20;
const MOST_GROUP_BYTES: u32 = 1 << 16;

/// What both kinds of files tell about their sound.
#[derive(Debug, Clone, Copy)]
struct Form {
    /// Bits of one channel in a second.
    bit_rate: u32,
    channels: Channels,
    layout: DsdLayout,
}

impl Form {
    fn check(self, input: &Input<'_>, offset: u64) -> Result<Self> {
        let limit = input.control().limits.max_channels;
        if self.channels.count() == 0 || self.bit_rate == 0 {
            let what = "the description of DSD has no channels or no sample rate";
            return Err(Error::damaged(what, offset));
        }
        if self.channels.count() > limit {
            return Err(Error::limit("the number of channels", limit));
        }
        let group = self.layout.channel_bytes;
        if !self.bit_rate.is_multiple_of(DsdLayout::BITS_PER_SAMPLE)
            || group > MOST_GROUP_BYTES
            || group > 1 && !group.is_multiple_of(DsdLayout::BYTES_PER_SAMPLE)
        {
            let what = format!("DSD with {} bits per second and blocks of {group} bytes", self.bit_rate);
            return Err(Error::unsupported(what));
        }
        Ok(self)
    }

    fn block_format(self) -> BlockFormat {
        BlockFormat {
            codec: Codec::Dsd(self.layout),
            sample_rate: self.bit_rate / DsdLayout::BITS_PER_SAMPLE,
            channels: self.channels,
            block_bytes: self.layout.channel_bytes.max(DsdLayout::BYTES_PER_SAMPLE) * u32::from(self.channels.count()),
            codec_config: Vec::new(),
        }
    }
}

/// Bytes of sound that are in the file and those that are missing.
fn bytes_of_sound(input: &Input<'_>, start: u64, claimed: u64, problems: &mut Problems) -> (u64, u64) {
    let available = input.size().saturating_sub(start);
    let missing = claimed.saturating_sub(available);
    if missing > 0 {
        let message = format!("{missing} of {claimed} bytes of sound are missing");
        problems.push(Problem::of_container(&Error::truncated(message, input.size())));
    }
    (claimed.min(available), missing)
}

/// The name of a chunk and what its size field tells.
fn chunk_at(input: &mut Input<'_>, offset: u64, endian: Endian) -> Result<([u8; 4], u64)> {
    const WHAT: &str = "the header of a chunk";
    let header = input.exactly(offset, CHUNK_HEADER_BYTES, WHAT)?;
    let mut reader = ByteReader::new(header, offset, endian, WHAT);
    Ok((reader.array()?, reader.u64()?))
}

pub(super) fn read_dsf(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<BlockFile> {
    let endian = Endian::Little;
    let header = input.exactly(start, DSF_HEADER_BYTES as usize, "the header of DSF")?;
    let mut reader = ByteReader::new(header, start, endian, "the header of DSF");
    reader.bytes((DSF_SIZES + u64::from(SIZE_BYTES)) as usize)?;
    let tag = reader.u64()?;

    let mut found = None;
    let mut offset = start + DSF_HEADER_BYTES;
    for _ in 0..MAX_CHUNKS {
        // Counts the header as well.
        let (id, size) = chunk_at(input, offset, endian)?;
        let Some(size) = size.checked_sub(CHUNK_HEADER_BYTES as u64) else {
            return Err(Error::damaged("the size of a chunk is wrong", offset));
        };
        let body = offset + CHUNK_HEADER_BYTES as u64;
        match &id {
            b"fmt " => found = Some(read_dsf_format(input, body)?),
            b"data" => {
                let Some((form, bits)) = found else {
                    return Err(Error::damaged("the sound comes before its description", offset));
                };
                let (bytes, missing_bytes) = bytes_of_sound(input, body, size, problems);
                let field = |offset, counts| SizeField {
                    offset,
                    bytes: SIZE_BYTES,
                    counts,
                };
                return Ok(BlockFile {
                    container: ContainerFormat::Dsf,
                    format: form.block_format(),
                    start: body,
                    bytes,
                    missing_bytes,
                    endian,
                    alignment: 1,
                    sizes: vec![
                        field(start + DSF_SIZES, Counts::FileFrom(start)),
                        field(
                            start + DSF_SIZES + u64::from(SIZE_BYTES),
                            Counts::Behind(start.saturating_add(tag)),
                        ),
                        field(bits.place, Counts::Bits),
                        field(offset + SIZE, Counts::SoundFrom(offset)),
                    ],
                    told_samples: Some(bits.count.div_ceil(DsdLayout::BITS_PER_SAMPLE.into())).filter(|&told| told > 0),
                });
            }
            _ => {}
        }
        offset = body.saturating_add(size);
    }
    Err(Error::damaged("the file has no sound", offset))
}

/// Bits of one channel, and where the file tells them.
#[derive(Debug, Clone, Copy)]
struct Bits {
    count: u64,
    place: u64,
}

fn read_dsf_format(input: &mut Input<'_>, body: u64) -> Result<(Form, Bits)> {
    const WHAT: &str = "the description of DSF";
    const BYTES: usize = 36;
    /// Lowest and highest bit first.
    const ONE_BIT: u32 = 1;
    const EIGHT_BITS: u32 = 8;
    let front = Speakers::FRONT_LEFT.with(Speakers::FRONT_RIGHT);
    let back = Speakers::BACK_LEFT.with(Speakers::BACK_RIGHT);
    let center = Speakers::FRONT_CENTER;
    let low = Speakers::LOW_FREQUENCY;
    let mut reader = ByteReader::new(input.exactly(body, BYTES, WHAT)?, body, Endian::Little, WHAT);
    let (_version, format) = (reader.u32()?, reader.u32()?);
    let (kind, channels) = (reader.u32()?, reader.u32()?);
    let (bit_rate, bits) = (reader.u32()?, reader.u32()?);
    let place = reader.offset();
    let (count, channel_bytes) = (reader.u64()?, reader.u32()?);
    if format != 0 || !matches!(bits, ONE_BIT | EIGHT_BITS) {
        return Err(Error::unsupported(format!(
            "DSF with the format {format} and {bits} bits"
        )));
    }
    let speakers = match kind {
        3 => front.with(center),
        4 => front.with(back),
        5 => front.with(center).with(low),
        6 => front.with(center).with(back),
        7 => front.with(center).with(low).with(back),
        _ => Speakers::from_mask(0),
    };
    if channel_bytes == 0 {
        return Err(Error::damaged("the description of DSF has blocks without bytes", body));
    }
    let form = Form {
        bit_rate,
        channels: Channels::with_mask(u16::try_from(channels).unwrap_or(u16::MAX), speakers.mask()),
        layout: DsdLayout {
            channel_bytes,
            is_lowest_first: bits == ONE_BIT,
        },
    };
    Ok((form.check(input, body)?, Bits { count, place }))
}

pub(super) fn read_dff(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<BlockFile> {
    let endian = Endian::Big;
    let mut form = None;
    let mut offset = start + DFF_HEADER_BYTES;
    for _ in 0..MAX_CHUNKS {
        let (id, size) = chunk_at(input, offset, endian)?;
        let body = offset + CHUNK_HEADER_BYTES as u64;
        let end = body.saturating_add(size);
        match &id {
            b"PROP" => form = Some(read_properties(input, body, end)?),
            // Compressed without loss.
            b"DST " => return Err(Error::unsupported("DSDIFF compressed with DST")),
            b"DSD " => {
                let Some(form) = form else {
                    return Err(Error::damaged("the sound comes before its description", offset));
                };
                let (bytes, missing_bytes) = bytes_of_sound(input, body, size, problems);
                let field = |offset, counts| SizeField {
                    offset,
                    bytes: SIZE_BYTES,
                    counts,
                };
                return Ok(BlockFile {
                    container: ContainerFormat::Dsdiff,
                    format: form.block_format(),
                    start: body,
                    bytes,
                    missing_bytes,
                    endian,
                    alignment: 2,
                    sizes: vec![
                        field(start + SIZE, Counts::FileFrom(start + CHUNK_HEADER_BYTES as u64)),
                        field(offset + SIZE, Counts::Sound),
                    ],
                    told_samples: None,
                });
            }
            _ => {}
        }
        offset = end.saturating_add(size % 2);
    }
    Err(Error::damaged("the file has no sound", offset))
}

/// The chunk `PROP` with chunks of its own.
fn read_properties(input: &mut Input<'_>, body: u64, end: u64) -> Result<Form> {
    const WHAT: &str = "the description of DSDIFF";
    const NAME_BYTES: u64 = 4;
    const NOT_COMPRESSED: [u8; 4] = *b"DSD ";
    let end = end.min(body + MAX_DESCRIPTION_BYTES);
    let (mut bit_rate, mut channels) = (0, Channels::new(0));
    let mut offset = body + NAME_BYTES;
    for _ in 0..MAX_CHUNKS {
        if offset.saturating_add(CHUNK_HEADER_BYTES as u64) > end {
            break;
        }
        let (id, size) = chunk_at(input, offset, Endian::Big)?;
        let body = offset + CHUNK_HEADER_BYTES as u64;
        let next = body.saturating_add(size).saturating_add(size % 2);
        let len = size.min(end - body) as usize;
        let data = input.exactly(body, len, WHAT)?;
        let mut reader = ByteReader::new(data, body, Endian::Big, WHAT);
        match &id {
            b"FS  " => bit_rate = reader.u32()?,
            b"CHNL" => {
                let count = reader.u16()?;
                let names = data.get(size_of::<u16>()..).unwrap_or_default().as_chunks().0;
                channels = Channels::with_mask(count, mask_of(names));
            }
            b"CMPR" => {
                let kind: [u8; 4] = reader.array()?;
                if kind != NOT_COMPRESSED {
                    let message = format!("DSDIFF compressed with {}", kind.escape_ascii());
                    return Err(Error::unsupported(message));
                }
            }
            _ => {}
        }
        offset = next;
    }
    let form = Form {
        bit_rate,
        channels,
        layout: DsdLayout {
            channel_bytes: 1,
            is_lowest_first: false,
        },
    };
    form.check(input, body)
}

/// 0 when a name is not known, or when the channels have another order than here.
fn mask_of(names: &[[u8; 4]]) -> u32 {
    let mut mask = 0;
    for name in names {
        let speaker = match name {
            b"SLFT" | b"MLFT" => Speakers::FRONT_LEFT,
            b"SRGT" | b"MRGT" => Speakers::FRONT_RIGHT,
            b"C   " => Speakers::FRONT_CENTER,
            b"LFE " => Speakers::LOW_FREQUENCY,
            b"LS  " => Speakers::BACK_LEFT,
            b"RS  " => Speakers::BACK_RIGHT,
            _ => return 0,
        };
        if speaker.mask() <= mask {
            return 0;
        }
        mask |= speaker.mask();
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speakers_in_another_order_are_not_named() {
        assert_eq!(mask_of(&[*b"SLFT", *b"SRGT"]), 0b11);
        assert_eq!(
            mask_of(&[*b"MLFT", *b"MRGT", *b"C   ", *b"LFE ", *b"LS  ", *b"RS  "]),
            0b11_1111
        );
        assert_eq!(mask_of(&[*b"SRGT", *b"SLFT"]), 0);
        assert_eq!(mask_of(&[*b"C000"]), 0);
    }

    #[test]
    fn words_alone_are_no_files() {
        assert_eq!(ContainerFormat::detect(b"DSD and other things to say"), None);
        assert_eq!(
            ContainerFormat::detect(b"DSD \x1c\0\0\0\0\0\0\0"),
            Some(ContainerFormat::Dsf)
        );
        assert_eq!(
            ContainerFormat::detect(b"FRM8\0\0\0\0\0\0\0\x10DSD "),
            Some(ContainerFormat::Dsdiff)
        );
        assert_eq!(ContainerFormat::detect(b"FRM8\0\0\0\0\0\0\0\x10AIFF"), None);
    }
}
