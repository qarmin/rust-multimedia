//! TTA (True Audio), version 1: a header, the sizes of all frames, and frames of about a second. All of them end with a CRC of 32 bits, so damage is found without decoding.

use alloc::{format, vec::Vec};

use super::{
    ContainerFormat, StatedLength, foreign_tags,
    listed::{Entry, ListedDemuxer},
};
use crate::{
    bytes::ByteReader,
    error::{Error, Result},
    input::Input,
    media::{Codec, CodecId, Endian, TimeBase, Track, TrackLabel},
    problem::{Problem, Problems},
    samples::{Channels, SampleFormat},
};

const MAGIC: [u8; 4] = *b"TTA1";
const CHECKSUM_BYTES: usize = 4;
const SIZE_BYTES: usize = 4;
/// A frame has 256/245 of a second.
const FRAME_TIME: (u64, u64) = (256, 245);
const FORMAT_FLOAT: u16 = 3;

/// `data` ends with its own checksum.
pub(crate) fn verify(data: &[u8], offset: u64) -> Result<()> {
    let is_right = data
        .split_last_chunk::<CHECKSUM_BYTES>()
        .is_some_and(|(body, sum)| crc32fast::hash(body) == u32::from_le_bytes(*sum));
    is_right
        .then_some(())
        .ok_or_else(|| Error::damaged("the checksum of a part of TTA is wrong", offset))
}

/// What the start of a file tells.
#[derive(Debug, Clone)]
pub(crate) struct Header {
    /// As it is in the file, with its checksum.
    data: Vec<u8>,
    format: u16,
    channels: u16,
    bits: u16,
    pub(crate) sample_rate: u32,
    pub(crate) samples: u32,
}

impl Header {
    pub(crate) const BYTES: usize = 22;
    /// Place of the number of samples.
    #[cfg(feature = "repair")]
    const SAMPLES: usize = 14;

    /// Whether the checksum is right has to be asked with [`verify`].
    pub(crate) fn parse(data: &[u8], start: u64) -> Result<Self> {
        let mut reader = ByteReader::new(data, start, Endian::Little, "the header of TTA");
        reader.bytes(MAGIC.len())?;
        let (format, channels, bits) = (reader.u16()?, reader.u16()?, reader.u16()?);
        let (sample_rate, samples) = (reader.u32()?, reader.u32()?);
        if channels == 0 || sample_rate == 0 || !(1..=32).contains(&bits) {
            return Err(Error::damaged("the header of TTA makes no sense", start));
        }
        Ok(Self {
            data: data.to_vec(),
            format,
            channels,
            bits,
            sample_rate,
            samples,
        })
    }

    /// Of all frames but the last one.
    pub(crate) fn frame_samples(&self) -> u64 {
        (u64::from(self.sample_rate) * FRAME_TIME.0 / FRAME_TIME.1).max(1)
    }

    pub(crate) fn frames(&self) -> u64 {
        u64::from(self.samples).div_ceil(self.frame_samples())
    }

    /// Length of the sizes of all frames with their checksum.
    pub(crate) fn table_bytes(&self) -> u64 {
        self.frames() * SIZE_BYTES as u64 + CHECKSUM_BYTES as u64
    }

    /// Samples of the frame that begins at a time.
    pub(crate) fn samples_from(&self, time: u64) -> u32 {
        u64::from(self.samples).saturating_sub(time).min(self.frame_samples()) as u32
    }

    /// The start of a file with other frames: the header and their sizes.
    #[cfg(feature = "repair")]
    pub(crate) fn render(&self, samples: u32, sizes: impl Iterator<Item = u32>) -> Vec<u8> {
        let mut data = self.data.clone();
        data.truncate(Self::SAMPLES);
        data.extend(samples.to_le_bytes());
        let checksum = crc32fast::hash(&data);
        data.extend(checksum.to_le_bytes());
        let table: Vec<_> = sizes.flat_map(u32::to_le_bytes).collect();
        data.extend(&table);
        data.extend(crc32fast::hash(&table).to_le_bytes());
        data
    }
}

/// The sizes in a table that ends with its checksum.
pub(crate) fn sizes_of(table: &[u8]) -> impl Iterator<Item = u32> {
    let sizes = table
        .split_last_chunk::<CHECKSUM_BYTES>()
        .map_or(&[][..], |(sizes, _)| sizes);
    sizes.as_chunks().0.iter().map(|size| u32::from_le_bytes(*size))
}

pub(crate) fn open(mut input: Input<'_>, start: u64) -> Result<ListedDemuxer<'_>> {
    let mut problems = Problems::default();
    let end = foreign_tags::trailing_start(&mut input)?.max(start);
    let limits = input.control().limits;
    let data = input.exactly(start, Header::BYTES, "the header of TTA")?;
    if let Err(error) = verify(data, start) {
        problems.push(Problem::of_container(&error));
    }
    let header = Header::parse(data, start)?;
    if header.channels > limits.max_channels {
        return Err(Error::limit("the number of channels", limits.max_channels));
    }

    let (frames, frame_samples) = (header.frames(), header.frame_samples());
    let table_start = start + Header::BYTES as u64;
    let table_bytes = header.table_bytes();
    if table_bytes > end.saturating_sub(table_start) {
        return Err(Error::truncated("the file ends in the sizes of the frames", end));
    }
    let table = input.exactly(table_start, table_bytes as usize, "the sizes of the frames")?;
    if let Err(error) = verify(table, table_start) {
        problems.push(Problem::of_container(&error));
    }
    let mut entries = Vec::new();
    let mut offset = table_start + table_bytes;
    for (index, bytes) in (0..frames).zip(sizes_of(table)) {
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
            duration: header.samples_from(time),
        });
        offset += u64::from(bytes);
    }

    let track = Track {
        id: 0,
        codec: Codec::Other(CodecId::Named("tta")),
        sample_rate: header.sample_rate,
        channels: Channels::new(header.channels),
        sample_format: if header.format == FORMAT_FLOAT {
            SampleFormat::F32
        } else {
            SampleFormat::Int {
                bits: header.bits as u8,
            }
        },
        time_base: TimeBase::of_samples(header.sample_rate),
        samples: Some(header.samples.into()),
        label: TrackLabel::NONE,
        coded_bytes: Some(entries.iter().map(|entry| u64::from(entry.bytes)).sum()),
        codec_config: header.data,
    };
    Ok(ListedDemuxer {
        input,
        format: ContainerFormat::Tta,
        tracks: [track],
        entries,
        delay: 0,
        verify,
        next: 0,
        problems,
        stated: StatedLength::Unneeded,
    })
}
