//! ASF, the container of WMA: an object with descriptions, one with packets of a fixed size, and tables for seeking.
//!
//! The packets hold pieces of the frames of all streams. They are handed out as they are, because no codec inside of them can be decoded yet.

pub(crate) mod objects;

use alloc::{borrow::Cow, format, vec::Vec};

use self::objects::{
    AUDIO, DATA, EXTENDED_STREAM_PROPERTIES, EXTENSION, EXTENSION_BYTES, FILE_PROPERTIES, Guid, HEADER_BYTES,
    STREAM_PROPERTIES, TOP_BYTES, split_header,
};
use super::{ContainerFormat, Demuxer};
use crate::{
    bytes::ByteReader,
    error::{Error, Result},
    input::Input,
    media::{Codec, CodecId, Endian, Packet, TimeBase, Track, TrackLabel, Trim},
    problem::{Problem, Problems},
    samples::{Channels, SampleFormat},
};

const WHAT: &str = "the description of ASF";
/// Behind the header of the object with the sound: the name of the file, the number of packets and two fixed bytes.
pub(crate) const DATA_FIELDS_BYTES: u64 = 26;
/// Descriptions of streams are a few hundred bytes long.
const MOST_STREAM_BYTES: u64 = 1 << 20;
/// The file is still being written or was recorded from a broadcast, so its lengths mean nothing.
const IS_BROADCAST: u32 = 1;
/// Lengths count in units of 100 ns, but the time for filling the buffer, which is a part of them, in milliseconds.
const UNITS_PER_SECOND: u128 = 10_000_000;
const UNITS_PER_MILLISECOND: u64 = 10_000;

#[derive(Debug, Clone, Copy)]
struct FileProperties {
    packets: u64,
    units: u64,
    packet_bytes: u32,
    is_broadcast: bool,
}

impl FileProperties {
    fn parse(body: &[u8], offset: u64) -> Result<Self> {
        const NAME_SIZE_AND_DATE: usize = 32;
        let mut reader = ByteReader::new(body, offset, Endian::Little, WHAT);
        reader.bytes(NAME_SIZE_AND_DATE)?;
        let (packets, play_units, _send_units) = (reader.u64()?, reader.u64()?, reader.u64()?);
        let (buffer_milliseconds, flags) = (reader.u64()?, reader.u32()?);
        let (least_bytes, most_bytes) = (reader.u32()?, reader.u32()?);
        if least_bytes == 0 || least_bytes != most_bytes {
            return Err(Error::damaged("the size of the packets of ASF makes no sense", offset));
        }
        Ok(Self {
            packets,
            units: play_units.saturating_sub(buffer_milliseconds.saturating_mul(UNITS_PER_MILLISECOND)),
            packet_bytes: least_bytes,
            is_broadcast: flags & IS_BROADCAST != 0,
        })
    }
}

/// Description of a stream as in WAV files.
#[derive(Debug, Clone)]
struct Stream {
    number: u32,
    tag: u16,
    channels: u16,
    sample_rate: u32,
    bits: u16,
    codec_config: Vec<u8>,
}

impl Stream {
    /// `None` when the stream is no sound.
    fn parse(body: &[u8], offset: u64) -> Result<Option<Self>> {
        const NUMBER_MASK: u16 = 0x7f;
        let mut reader = ByteReader::new(body, offset, Endian::Little, WHAT);
        let kind: Guid = reader.array()?;
        let _correction: Guid = reader.array()?;
        let _time_offset = reader.u64()?;
        let (format_bytes, _correction_bytes) = (reader.u32()?, reader.u32()?);
        let number = reader.u16()? & NUMBER_MASK;
        reader.u32()?;
        if kind != AUDIO {
            return Ok(None);
        }
        let place = reader.offset();
        let mut format = ByteReader::new(
            reader.bytes(format_bytes as usize)?,
            place,
            Endian::Little,
            "the format of the sound",
        );
        let (tag, channels, sample_rate) = (format.u16()?, format.u16()?, format.u32()?);
        let (_bytes_per_second, _block_bytes, bits) = (format.u32()?, format.u16()?, format.u16()?);
        // Older formats end here.
        let codec_config = match format.u16() {
            Ok(len) => format.bytes(len.into())?.to_vec(),
            Err(_) => Vec::new(),
        };
        if channels == 0 || sample_rate == 0 {
            return Err(Error::damaged("the format of the sound makes no sense", place));
        }
        Ok(Some(Self {
            number: number.into(),
            tag,
            channels,
            sample_rate,
            bits,
            codec_config,
        }))
    }

    /// The same inside of an extended description, where it is the last part.
    fn parse_extended(body: &[u8], offset: u64) -> Result<Option<Self>> {
        const FIXED_BYTES: usize = 60;
        const SYSTEM_NAME_BYTES: usize = 18;
        let mut reader = ByteReader::new(body, offset, Endian::Little, WHAT);
        reader.bytes(FIXED_BYTES)?;
        let (names, systems) = (reader.u16()?, reader.u16()?);
        for _ in 0..names {
            let _language = reader.u16()?;
            let len = reader.u16()?;
            reader.bytes(len.into())?;
        }
        for _ in 0..systems {
            reader.bytes(SYSTEM_NAME_BYTES)?;
            let len = reader.u32()?;
            reader.bytes(len as usize)?;
        }
        if reader.left() < HEADER_BYTES || reader.array::<{ size_of::<Guid>() }>()? != STREAM_PROPERTIES {
            return Ok(None);
        }
        reader.u64()?;
        let place = reader.offset();
        Self::parse(reader.bytes(reader.left())?, place)
    }

    fn codec(&self) -> Codec {
        Codec::Other(match self.tag {
            0x000a => CodecId::Named("wmavoice"),
            0x0160 => CodecId::Named("wmav1"),
            0x0161 => CodecId::Named("wmav2"),
            0x0162 => CodecId::Named("wmapro"),
            LOSSLESS_TAG => CodecId::Named("wmalossless"),
            tag => CodecId::Wave(tag),
        })
    }

    const fn sample_format(&self) -> SampleFormat {
        match self.tag {
            PCM_TAG | LOSSLESS_TAG if matches!(self.bits, 1..=32) => SampleFormat::Int { bits: self.bits as u8 },
            _ => SampleFormat::F32,
        }
    }
}

const PCM_TAG: u16 = 1;
const LOSSLESS_TAG: u16 = 0x0163;

#[derive(Debug, Default)]
struct Description {
    file: Option<FileProperties>,
    /// The first one of sound.
    stream: Option<Stream>,
}

impl Description {
    /// Reads all objects of a part of the file.
    fn read(&mut self, input: &mut Input<'_>, mut offset: u64, end: u64, is_extension: bool) -> Result<()> {
        while end.saturating_sub(offset) >= HEADER_BYTES as u64 {
            let header = split_header(input.exactly(offset, HEADER_BYTES, WHAT)?);
            let broken = || Error::damaged("an object of ASF has a wrong length", offset);
            let (name, bytes) = header
                .filter(|&(_, bytes)| bytes >= HEADER_BYTES as u64 && bytes <= end - offset)
                .ok_or_else(broken)?;
            let body = offset + HEADER_BYTES as u64;
            let body_bytes = bytes - HEADER_BYTES as u64;
            match name {
                EXTENSION if !is_extension => {
                    let start = (offset + EXTENSION_BYTES as u64).min(offset + bytes);
                    self.read(input, start, offset + bytes, true)?;
                }
                FILE_PROPERTIES | STREAM_PROPERTIES | EXTENDED_STREAM_PROPERTIES if body_bytes <= MOST_STREAM_BYTES => {
                    let data = input.exactly(body, body_bytes as usize, WHAT)?;
                    match name {
                        FILE_PROPERTIES => self.file = Some(FileProperties::parse(data, body)?),
                        _ if self.stream.is_some() => {}
                        STREAM_PROPERTIES => self.stream = Stream::parse(data, body)?,
                        _ => self.stream = Stream::parse_extended(data, body)?,
                    }
                }
                _ => {}
            }
            offset += bytes;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct AsfDemuxer<'a> {
    input: Input<'a>,
    tracks: [Track; 1],
    /// Where the packets begin.
    start: u64,
    packet_bytes: u32,
    /// Those that are there.
    packets: u64,
    /// Those that the file should have, over which the time is shared out.
    told_packets: u64,
    next: u64,
    problems: Problems,
}

pub(super) fn open(mut input: Input<'_>, start: u64) -> Result<AsfDemuxer<'_>> {
    let mut problems = Problems::default();
    let top = input.exactly(start, TOP_BYTES, WHAT)?;
    let header_bytes = split_header(top).map_or(0, |(_, bytes)| bytes);
    let size = input.size();
    if header_bytes < TOP_BYTES as u64 {
        return Err(Error::damaged("the description of ASF has a wrong length", start));
    }
    if header_bytes > size - start {
        return Err(Error::truncated("the file ends in the description of ASF", size));
    }
    let header_end = start + header_bytes;
    let mut description = Description::default();
    description.read(&mut input, start + TOP_BYTES as u64, header_end, false)?;
    let file = description
        .file
        .ok_or_else(|| Error::damaged("ASF without a description of the file", start))?;
    let stream = description
        .stream
        .ok_or_else(|| Error::unsupported("ASF without sound"))?;
    let limits = input.control().limits;
    if stream.channels > limits.max_channels {
        return Err(Error::limit("the number of channels", limits.max_channels));
    }
    if file.packet_bytes as usize > limits.max_packet_bytes {
        return Err(Error::limit("the size of a packet", limits.max_packet_bytes));
    }

    let head_bytes = HEADER_BYTES as u64 + DATA_FIELDS_BYTES;
    let head = input.exactly(header_end, head_bytes as usize, "the header of the sound of ASF")?;
    let (name, data_bytes) = split_header(head).unwrap_or_default();
    if name != DATA {
        return Err(Error::damaged(
            "the sound does not follow the description of ASF",
            header_end,
        ));
    }
    let sound_start = header_end + head_bytes;
    let packet_bytes = u64::from(file.packet_bytes);
    let there = (size - sound_start) / packet_bytes;
    let (packets, told_packets) = if file.is_broadcast || data_bytes < head_bytes {
        (there, there)
    } else {
        let told = (data_bytes - head_bytes) / packet_bytes;
        if told != file.packets {
            let message = format!("{} packets of sound where {} are announced", told, file.packets);
            problems.push(Problem::of_container(&Error::damaged(message, header_end)));
        }
        if told > there {
            let message = format!("{} of {told} packets are missing", told - there);
            problems.push(Problem::of_container(&Error::truncated(message, size)));
        }
        (told.min(there), told)
    };
    let samples = u128::from(file.units) * u128::from(stream.sample_rate) / UNITS_PER_SECOND;
    let track = Track {
        id: stream.number,
        codec: stream.codec(),
        sample_rate: stream.sample_rate,
        channels: Channels::new(stream.channels),
        sample_format: stream.sample_format(),
        time_base: TimeBase::of_samples(stream.sample_rate),
        samples: (!file.is_broadcast).then(|| u64::try_from(samples).unwrap_or(u64::MAX)),
        label: TrackLabel::NONE,
        coded_bytes: Some(packets * packet_bytes),
        codec_config: stream.codec_config,
    };
    Ok(AsfDemuxer {
        input,
        tracks: [track],
        start: sound_start,
        packet_bytes: file.packet_bytes,
        packets,
        told_packets,
        next: 0,
        problems,
    })
}

impl AsfDemuxer<'_> {
    /// Only nearly right: packets have times of their own, but the sound is spread evenly in most files.
    fn time_of(&self, packet: u64) -> Option<i64> {
        let samples = u128::from(self.tracks[0].samples?);
        let time = samples * u128::from(packet) / u128::from(self.told_packets.max(1));
        i64::try_from(time).ok()
    }
}

impl Demuxer for AsfDemuxer<'_> {
    fn format(&self) -> ContainerFormat {
        ContainerFormat::Asf
    }

    fn source_size(&self) -> u64 {
        self.input.size()
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        if self.next >= self.packets {
            return Ok(None);
        }
        let offset = self.start + self.next * u64::from(self.packet_bytes);
        let time = self.time_of(self.next);
        self.next += 1;
        let duration = self
            .time_of(self.next)
            .zip(time)
            .map(|(end, start)| end.abs_diff(start));
        let data = self.input.exactly(offset, self.packet_bytes as usize, "a packet")?;
        Ok(Some(Packet {
            track: self.tracks[0].id,
            offset,
            time,
            duration,
            trim: Trim::default(),
            new_track: None,
            data: Cow::Borrowed(data),
        }))
    }

    fn seek(&mut self, _track: u32, time: i64) -> Result<()> {
        let samples = self.tracks[0].samples.unwrap_or(0).max(1);
        let time = u128::try_from(time).unwrap_or(0).min(samples.into());
        let packet = time * u128::from(self.told_packets) / u128::from(samples);
        self.next = u64::try_from(packet).unwrap_or(u64::MAX).min(self.packets);
        Ok(())
    }

    fn take_problems(&mut self) -> Problems {
        core::mem::take(&mut self.problems)
    }
}
