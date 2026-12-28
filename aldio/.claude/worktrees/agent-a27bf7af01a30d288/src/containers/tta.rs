//! TTA (True Audio), version 1: a header, the sizes of all frames, and frames of about a second. All of them end with a CRC of 32 bits, so damage is found without decoding.

use super::{
    ContainerFormat, foreign_tags,
    listed::{Entry, ListedDemuxer},
};
use crate::{
    bytes::ByteReader,
    error::{Error, Result},
    input::Input,
    media::{Codec, CodecId, Endian, TimeBase, Track},
    problem::{Problem, Problems},
    samples::{Channels, SampleFormat},
};

const MAGIC: [u8; 4] = *b"TTA1";
const HEADER_BYTES: usize = 22;
const CHECKSUM_BYTES: usize = 4;
const SIZE_BYTES: usize = 4;
/// A frame has 256/245 of a second.
const FRAME_TIME: (u64, u64) = (256, 245);
const FORMAT_FLOAT: u16 = 3;

/// `data` ends with its own checksum.
fn verify(data: &[u8], offset: u64) -> Result<()> {
    let is_right = data
        .split_last_chunk::<CHECKSUM_BYTES>()
        .is_some_and(|(body, sum)| crc32fast::hash(body) == u32::from_le_bytes(*sum));
    is_right
        .then_some(())
        .ok_or_else(|| Error::damaged("the checksum of a part of TTA is wrong", offset))
}

pub(super) fn open(mut input: Input<'_>, start: u64) -> Result<ListedDemuxer<'_>> {
    const WHAT: &str = "the header of TTA";
    let mut problems = Problems::default();
    let end = foreign_tags::trailing_start(&mut input)?.max(start);
    let limits = input.control().limits;
    let header = input.exactly(start, HEADER_BYTES, WHAT)?;
    if let Err(error) = verify(header, start) {
        problems.push(Problem::of_container(&error));
    }
    let codec_config = header.to_vec();
    let mut reader = ByteReader::new(header, start, Endian::Little, WHAT);
    reader.bytes(MAGIC.len())?;
    let (format, channels, bits) = (reader.u16()?, reader.u16()?, reader.u16()?);
    let (sample_rate, samples) = (reader.u32()?, reader.u32()?);
    if channels == 0 || sample_rate == 0 || !(1..=32).contains(&bits) {
        return Err(Error::damaged("the header of TTA makes no sense", start));
    }
    if channels > limits.max_channels {
        return Err(Error::limit("the number of channels", limits.max_channels));
    }

    let frame_samples = (u64::from(sample_rate) * FRAME_TIME.0 / FRAME_TIME.1).max(1);
    let frames = u64::from(samples).div_ceil(frame_samples);
    let table_start = start + HEADER_BYTES as u64;
    let table_bytes = frames * SIZE_BYTES as u64 + CHECKSUM_BYTES as u64;
    if table_bytes > end.saturating_sub(table_start) {
        return Err(Error::truncated("the file ends in the sizes of the frames", end));
    }
    let table = input.exactly(table_start, table_bytes as usize, "the sizes of the frames")?;
    if let Err(error) = verify(table, table_start) {
        problems.push(Problem::of_container(&error));
    }
    let (sizes, _) = table.as_chunks::<SIZE_BYTES>();
    let mut entries = Vec::new();
    let mut offset = table_start + table_bytes;
    for (index, size) in (0..frames).zip(sizes) {
        let bytes = u32::from_le_bytes(*size);
        let time = index * frame_samples;
        if u64::from(bytes) > end.saturating_sub(offset) {
            let message = format!("{} of {frames} frames are missing", frames - index);
            problems.push(Problem::of_container(&Error::truncated(message, end)));
            break;
        }
        if bytes as usize > limits.max_packet_bytes {
            return Err(Error::limit("the size of a frame", limits.max_packet_bytes));
        }
        entries.push(Entry {
            offset,
            bytes,
            time,
            duration: (u64::from(samples) - time).min(frame_samples) as u32,
        });
        offset += u64::from(bytes);
    }

    let track = Track {
        id: 0,
        codec: Codec::Other(CodecId::Named("tta")),
        sample_rate,
        channels: Channels::new(channels),
        sample_format: if format == FORMAT_FLOAT {
            SampleFormat::F32
        } else {
            SampleFormat::Int { bits: bits as u8 }
        },
        time_base: TimeBase::of_samples(sample_rate),
        samples: Some(samples.into()),
        coded_bytes: Some(entries.iter().map(|entry| u64::from(entry.bytes)).sum()),
        codec_config,
    };
    Ok(ListedDemuxer {
        input,
        format: ContainerFormat::Tta,
        tracks: [track],
        entries,
        verify,
        next: 0,
        problems,
    })
}
