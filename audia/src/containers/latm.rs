//! AAC in LATM with the headers of LOAS (ISO/IEC 14496-3), as in broadcasts and in WAV. Its packets do not begin at whole bytes, so they are moved.

use alloc::{borrow::Cow, boxed::Box, vec::Vec};

use super::{
    ContainerFormat, Demuxer,
    correction::{SetOutput, correct_tracks},
};
#[cfg(feature = "repair")]
use crate::bits::BitWriter;
use crate::{
    bits::BitReader,
    codecs::aac::AacConfig,
    control::{Cancel, Stage},
    error::{Error, Result},
    input::{Input, ToldTime},
    media::{Codec, Packet, TimeBase, Track, TrackLabel, Trim},
    problem::{Problem, Problems},
    samples::{Channels, SampleFormat},
};

const TRACK_ID: u32 = 0;
pub(super) const SAMPLES: u32 = 1024;
const HEADER_BYTES: usize = 3;
/// The first byte and the bits of the second one that all headers have.
const SYNC: [u8; 2] = [0x56, 0xe0];
/// Shorter frames cannot hold a packet and its length.
const LEAST_BYTES: u16 = 4;
/// What the length in a header can tell.
#[cfg(feature = "repair")]
const MOST_BYTES: usize = 0x1fff;
const SEARCH_BYTES: usize = 1 << 16;
/// A longer gap is a clock that was set anew.
const LONGEST_GAP_SECONDS: u64 = 60;

#[derive(Debug, Clone, Copy)]
struct Frame {
    offset: u64,
    /// Behind the header.
    bytes: u16,
    /// Counts the lost ones in front of it as well.
    number: u64,
    /// Damage lies between it and the frame before.
    is_behind_loss: bool,
}

impl Frame {
    fn parse(data: &[u8], offset: u64) -> Option<Self> {
        let &[first, second, third] = data.first_chunk::<HEADER_BYTES>()?;
        let bytes = u16::from_be_bytes([second & !SYNC[1], third]);
        let is_right = first == SYNC[0] && second & SYNC[1] == SYNC[1] && bytes >= LEAST_BYTES;
        is_right.then_some(Self {
            offset,
            bytes,
            number: 0,
            is_behind_loss: false,
        })
    }

    const fn end(self) -> u64 {
        self.offset + HEADER_BYTES as u64 + self.bytes as u64
    }
}

/// Whether some frames follow each other anywhere in `data`.
pub(super) fn has_frames(data: &[u8]) -> bool {
    const SURE_FRAMES: usize = 3;
    memchr::memchr_iter(SYNC[0], data).any(|mut place| {
        (0..SURE_FRAMES).all(|_| {
            let frame = data.get(place..).and_then(|data| Frame::parse(data, place as u64));
            place = frame.map_or(place, |frame| frame.end() as usize);
            frame.is_some()
        })
    })
}

/// What a frame holds.
struct Content {
    /// The description, which not every frame repeats.
    config: Option<Vec<u8>>,
    packet: Vec<u8>,
}

/// Why a frame cannot be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    Unsupported(&'static str),
    Damaged(&'static str),
}

impl Fault {
    fn at(self, offset: u64) -> Error {
        match self {
            Self::Unsupported(what) => Error::unsupported(what).at_offset(offset),
            Self::Damaged(what) => Error::damaged(what, offset),
        }
    }
}

/// Copies bits so that the first one begins a byte. The last byte is filled up with zeros.
fn bits_of(data: &[u8], start: usize, count: usize) -> Vec<u8> {
    let mut reader = BitReader::new(data.get(start / 8..).unwrap_or_default());
    reader.bits((start % 8) as u32);
    let count = count.min((data.len() * 8).saturating_sub(start));
    let mut bytes: Vec<_> = (0..count / 8).map(|_| reader.bits(8) as u8).collect();
    let rest = (count % 8) as u32;
    if rest > 0 {
        bytes.push((reader.bits(rest) << (8 - rest)) as u8);
    }
    bytes
}

/// `LatmGetValue`
fn value_of(reader: &mut BitReader<'_>) -> u64 {
    let bytes = reader.bits(2) as u32 + 1;
    reader.bits(8 * bytes)
}

/// Reads `StreamMuxConfig` up to the lengths of the packets and returns the description of AAC.
fn read_config(data: &[u8], reader: &mut BitReader<'_>) -> Result<Vec<u8>, Fault> {
    const SEVERAL: Fault = Fault::Unsupported("LATM with several streams, layers or packets in a frame");
    const CUT: Fault = Fault::Damaged("the description of LATM is cut off");
    let is_new = reader.bit();
    if is_new {
        if reader.bit() {
            return Err(Fault::Unsupported("a newer version of LATM"));
        }
        value_of(reader);
    }
    let has_same_timing = reader.bit();
    let more_packets = reader.bits(6);
    let more_programs = reader.bits(4);
    let more_layers = reader.bits(3);
    if !has_same_timing || more_packets + more_programs + more_layers > 0 {
        return Err(SEVERAL);
    }
    let told_bits = is_new.then(|| value_of(reader) as usize);
    let start = reader.position();
    let rest = bits_of(data, start, usize::MAX);
    let bits = match told_bits {
        Some(bits) => bits,
        None => AacConfig::bits_of(&rest).map_err(Fault::Unsupported)?,
    };
    if start.saturating_add(bits) > data.len() * 8 {
        return Err(CUT);
    }
    let config = bits_of(&rest, 0, bits);
    reader.skip_far(bits);
    if reader.bits(3) != 0 {
        return Err(Fault::Unsupported("LATM with packets of fixed length"));
    }
    let _fullness = reader.bits(8);
    let has_other_data = reader.bit();
    if has_other_data {
        if is_new {
            value_of(reader);
        } else {
            while reader.bits(9) >> 8 == 1 && !reader.is_overrun() {}
        }
    }
    let has_checksum = reader.bit();
    if has_checksum {
        reader.bits(8);
    }
    if reader.is_overrun() { Err(CUT) } else { Ok(config) }
}

/// Reads `AudioMuxElement`, which follows the header of a frame.
fn read_content(data: &[u8]) -> Result<Content, Fault> {
    let mut reader = BitReader::new(data);
    let is_like_the_last = reader.bit();
    let config = if is_like_the_last {
        None
    } else {
        Some(read_config(data, &mut reader)?)
    };
    let mut bytes = 0;
    loop {
        let more = reader.bits(8) as usize;
        bytes += more;
        if more < 255 || reader.is_overrun() {
            break;
        }
    }
    let start = reader.position();
    if bytes == 0 || start + bytes * 8 > data.len() * 8 {
        return Err(Fault::Damaged("a packet is longer than its frame of LATM"));
    }
    let packet = bits_of(data, start, bytes * 8);
    Ok(Content { config, packet })
}

/// Sample rate of the core of AAC, when a whole frame tells it.
#[cfg(feature = "repair")]
pub(super) fn rate_of(frame: &[u8]) -> Option<u32> {
    const IS_LIKE_THE_LAST: u8 = 0x80;
    let content = frame.get(HEADER_BYTES..)?;
    content.first().filter(|&first| first & IS_LIKE_THE_LAST == 0)?;
    let config = read_content(content).ok()?.config?;
    AacConfig::parse(&config).ok().map(|config| config.sample_rate)
}

/// Puts packets into frames, of which every now and then one repeats the description.
#[cfg(feature = "repair")]
pub(crate) struct LatmWriter {
    config: Vec<u8>,
    config_bits: usize,
    /// Frames until the next one with the description.
    left: u32,
}

#[cfg(feature = "repair")]
impl LatmWriter {
    /// `config` is the description of AAC as other containers hold it.
    pub(super) fn new(config: &[u8]) -> Result<Self> {
        Ok(Self {
            config: config.to_vec(),
            // What stands behind it for newer decoders is not part of this version of LATM.
            config_bits: AacConfig::bits_of(config).map_err(Error::unsupported)?,
            left: 0,
        })
    }

    pub(super) fn frame(&mut self, packet: &[u8]) -> Result<Vec<u8>> {
        /// About twice in a second, for players that begin in the middle.
        const DISTANCE: u32 = 20;
        const UNKNOWN_FULLNESS: u32 = 0xff;
        let mut bits = BitWriter::default();
        if self.left == 0 {
            self.left = DISTANCE;
            // It has a description, of the first version, and all streams have the same times.
            bits.push(0b001, 3);
            // One packet, program and layer.
            bits.push(0, 6 + 4 + 3);
            for place in 0..self.config_bits.div_ceil(8) {
                let byte = u32::from(self.config.get(place).copied().unwrap_or(0));
                let count = (self.config_bits - 8 * place).min(8) as u32;
                bits.push(byte >> (8 - count), count);
            }
            // The packets tell their length.
            bits.push(0, 3);
            bits.push(UNKNOWN_FULLNESS, 8);
            // Neither other data nor a checksum.
            bits.push(0, 2);
        } else {
            bits.push(1, 1);
        }
        self.left -= 1;
        for _ in 0..packet.len() / 255 {
            bits.push(255, 8);
        }
        bits.push((packet.len() % 255) as u32, 8);
        for &byte in packet {
            bits.push(byte.into(), 8);
        }
        let mut content = bits.bytes;
        content.resize(content.len().max(LEAST_BYTES.into()), 0);
        if content.len() > MOST_BYTES {
            return Err(Error::unsupported("a packet of AAC that is too long for LATM"));
        }
        let [high, low] = (content.len() as u16).to_be_bytes();
        Ok([&[SYNC[0], SYNC[1] | high, low], &content[..]].concat())
    }
}

/// The next frame that another one or the end of the stream follows.
fn find(input: &mut Input<'_>, mut offset: u64) -> Result<Option<Frame>> {
    loop {
        let data = input.up_to(offset, SEARCH_BYTES)?;
        let len = data.len();
        let places: Vec<_> = memchr::memchr_iter(SYNC[0], data)
            .filter_map(|place| Frame::parse(data.get(place..)?, offset + place as u64))
            .collect();
        for frame in places {
            if is_followed(input, frame)? {
                return Ok(Some(frame));
            }
        }
        if len < SEARCH_BYTES {
            return Ok(None);
        }
        offset += (len - HEADER_BYTES + 1) as u64;
    }
}

fn is_followed(input: &mut Input<'_>, frame: Frame) -> Result<bool> {
    let end = frame.end();
    Ok(end == input.size() || Frame::parse(input.up_to(end, HEADER_BYTES)?, end).is_some())
}

/// Walks over the whole stream, which may begin inside of a frame.
fn walk(input: &mut Input<'_>, problems: &mut Problems) -> Result<Vec<Frame>> {
    let mut frames = Vec::new();
    let size = input.size();
    let mut next = find(input, 0)?;
    while let Some(frame) = next {
        input.control().report_in(Stage::Opening, frame.offset, size);
        frames.push(frame);
        let end = frame.end();
        if end >= size {
            break;
        }
        next = Frame::parse(input.up_to(end, HEADER_BYTES)?, end);
        if next.is_some_and(|next| next.end() <= size) {
            continue;
        }
        let is_cut = next.is_some();
        next = find(input, end + 1)?.map(|next| Frame {
            is_behind_loss: true,
            ..next
        });
        let is_at_end = next.is_none() && (is_cut || size - end < HEADER_BYTES as u64);
        if is_at_end && input.ends_anywhere {
            break;
        }
        let error = if is_cut && next.is_none() {
            Error::truncated("the last frame of LATM is not complete", end)
        } else {
            Error::damaged("no frame of LATM where one should be", end)
        };
        problems.push(Problem::of_container(&error));
    }
    Ok(frames)
}

/// Numbers the frames by their times. Those that the container tells show how many were lost, but only count behind damage, because they are rounded.
fn number(frames: &mut [Frame], told_times: &[ToldTime], sample_rate: u32, cancel: &Cancel) -> Result<()> {
    if told_times.is_empty() {
        return estimate_numbers(frames, sample_rate, cancel);
    }
    let mut told_times = told_times.iter().peekable();
    let mut next = 0;
    // The last time that was told, and the number of its frame.
    let mut known: Option<(u64, u64)> = None;
    // The first frame behind the last damage, as long as it is not known how many are missing in front of it.
    let mut behind_loss = None;
    for index in 0..frames.len() {
        cancel.check_step(index)?;
        let Some(frame) = frames.get_mut(index) else { break };
        frame.number = next;
        if frame.is_behind_loss {
            behind_loss.get_or_insert(index);
        }
        let offset = frame.offset;
        let mut told = None;
        while let Some(&time) = told_times.next_if(|told| told.place <= offset) {
            told = Some(ToldTime {
                is_behind_loss: time.is_behind_loss || told.is_some_and(|told: ToldTime| told.is_behind_loss),
                bytes_per_second: 0,
                ..time
            });
        }
        if let Some(told) = told {
            if told.is_behind_loss {
                behind_loss.get_or_insert(index);
            }
            if let Some((first, (from, number))) = behind_loss.zip(known) {
                let expected = number.saturating_add(frames_between(from, told.time, sample_rate));
                let lost = expected.saturating_sub(next);
                if lost * u64::from(SAMPLES) <= LONGEST_GAP_SECONDS * u64::from(sample_rate) {
                    for frame in frames.get_mut(first..=index).unwrap_or_default() {
                        frame.number += lost;
                    }
                    next += lost;
                }
            }
            known = Some((told.time, next));
            behind_loss = None;
        }
        next += 1;
    }
    Ok(())
}

/// Numbers the frames in a container without times. The bytes between two of them tell about how many were lost there, at least one.
fn estimate_numbers(frames: &mut [Frame], sample_rate: u32, cancel: &Cancel) -> Result<()> {
    let bytes: u64 = frames.iter().map(|frame| frame.end() - frame.offset).sum();
    let usual = (bytes / (frames.len() as u64).max(1)).max(1);
    let most = LONGEST_GAP_SECONDS * u64::from(sample_rate) / u64::from(SAMPLES);
    let mut next = 0;
    let mut end = 0;
    for (index, frame) in frames.iter_mut().enumerate() {
        cancel.check_step(index)?;
        if frame.is_behind_loss {
            let gap = frame.offset.saturating_sub(end);
            next += ((gap + usual / 2) / usual).clamp(1, most.max(1));
        }
        frame.number = next;
        next += 1;
        end = frame.end();
    }
    Ok(())
}

/// Whole frames between two times of the container.
fn frames_between(from: u64, to: u64, sample_rate: u32) -> u64 {
    const TIME_RATE: u128 = 90_000;
    const TIME_MASK: u64 = (1 << 33) - 1;
    let passed = u128::from(to.wrapping_sub(from) & TIME_MASK) * u128::from(sample_rate);
    let frame = TIME_RATE * u128::from(SAMPLES);
    u64::try_from((passed + frame / 2) / frame).unwrap_or(u64::MAX)
}

/// Frames up to the end of the last one, with those that were lost.
fn count_of(frames: &[Frame]) -> u64 {
    frames.last().map_or(0, |last| last.number + 1)
}

struct LatmDemuxer<'a> {
    input: Input<'a>,
    tracks: [Track; 1],
    frames: Vec<Frame>,
    next: usize,
    /// As the stream holds it.
    config: Vec<u8>,
    problems: Problems,
}

pub(super) fn open(mut input: Input<'_>) -> Result<Box<dyn Demuxer + '_>> {
    let mut problems = Problems::default();
    let mut frames = walk(&mut input, &mut problems)?;
    let mut described = None;
    for (index, frame) in frames.iter().enumerate() {
        match read_content(content_of(&mut input, *frame)?) {
            Ok(Content {
                config: Some(config), ..
            }) => {
                described = Some((index, config));
                break;
            }
            Err(fault @ Fault::Unsupported(_)) => return Err(fault.at(frame.offset)),
            Ok(_) | Err(Fault::Damaged(_)) => {}
        }
    }
    let Some((first, config)) = described else {
        // Packets of MPEG-4 Systems have the same name in the tables of MPEG-TS.
        return Err(if has_frames(input.up_to(0, SEARCH_BYTES)?) {
            Error::damaged("no description of AAC in LATM was found", 0)
        } else {
            Error::unsupported("AAC called LATM without its headers")
        });
    };
    let known = AacConfig::parse(&config).map_err(Error::unsupported)?;
    number(
        &mut frames,
        &input.told_times,
        known.sample_rate,
        &input.control().cancel,
    )?;
    // Nobody can play what comes in front of the description.
    frames.drain(..first);
    let before = frames.first().map_or(0, |frame| frame.number);
    for frame in &mut frames {
        frame.number -= before;
    }
    let track = Track {
        id: TRACK_ID,
        codec: Codec::Aac,
        sample_rate: known.sample_rate,
        channels: known.channels(),
        sample_format: SampleFormat::F32,
        time_base: TimeBase::of_samples(known.sample_rate),
        samples: Some(count_of(&frames) * u64::from(SAMPLES)),
        label: TrackLabel::NONE,
        coded_bytes: Some(frames.iter().map(|frame| u64::from(frame.bytes)).sum()),
        codec_config: config.clone(),
    };
    let mut demuxer = LatmDemuxer {
        input,
        tracks: [track],
        frames,
        next: 0,
        config,
        problems,
    };
    correct_tracks(&mut demuxer)?;
    Ok(Box::new(demuxer))
}

fn content_of<'i>(input: &'i mut Input<'_>, frame: Frame) -> Result<&'i [u8]> {
    input.exactly(
        frame.offset + HEADER_BYTES as u64,
        usize::from(frame.bytes),
        "a frame of LATM",
    )
}

impl SetOutput for LatmDemuxer<'_> {
    fn set_output(&mut self, _index: usize, sample_rate: u32, channels: Channels) {
        let [track] = &mut self.tracks;
        (track.sample_rate, track.channels) = (sample_rate, channels);
        let ticks = (count_of(&self.frames) * u64::from(SAMPLES)).cast_signed();
        track.samples = Some(track.time_base.to_samples(ticks, sample_rate).unsigned_abs());
    }
}

impl Demuxer for LatmDemuxer<'_> {
    /// The container around it has the name that counts.
    fn format(&self) -> ContainerFormat {
        ContainerFormat::MpegTs
    }

    fn source_size(&self) -> u64 {
        self.input.size()
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        let Some(&frame) = self.frames.get(self.next) else {
            return Ok(None);
        };
        let time = (frame.number * u64::from(SAMPLES)).cast_signed();
        self.next += 1;
        let content = read_content(content_of(&mut self.input, frame)?);
        let Content { config, packet } = content.map_err(|fault| fault.at(frame.offset))?;
        if config.is_some_and(|config| config != self.config) {
            return Err(Error::unsupported("LATM whose description changes").at_offset(frame.offset));
        }
        Ok(Some(Packet {
            track: TRACK_ID,
            offset: frame.offset,
            time: Some(time),
            duration: Some(SAMPLES.into()),
            trim: Trim::default(),
            new_track: None,
            data: Cow::Owned(packet),
        }))
    }

    fn seek(&mut self, _track: u32, time: i64) -> Result<()> {
        let number = u64::try_from(time).unwrap_or(0) / u64::from(SAMPLES);
        let behind = self.frames.partition_point(|frame| frame.number <= number);
        self.next = behind.saturating_sub(1);
        Ok(())
    }

    fn take_problems(&mut self) -> Problems {
        core::mem::take(&mut self.problems)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The start of a file that ffmpeg wrote, with a made up packet of 3 bytes.
    const FRAME: [u8; 12] = [0x20, 0x00, 0x11, 0x90, 0x1f, 0xe0, 0x1d, 0x55, 0x99, 0xdc, 0, 0];

    #[test]
    fn packets_are_moved_to_whole_bytes() {
        assert_eq!(bits_of(&[0x12, 0x34, 0x56], 4, 16), [0x23, 0x45]);
        assert_eq!(bits_of(&[0x12, 0x34, 0x56], 12, usize::MAX), [0x45, 0x60]);
        let content = read_content(&FRAME).unwrap();
        assert_eq!(content.config.unwrap(), [0x11, 0x90]);
        assert_eq!(content.packet.len(), 3);
        assert!(read_content(&FRAME[..8]).is_err());
        assert!(read_content(&[]).is_err());
    }

    #[cfg(feature = "repair")]
    #[test]
    fn new_frames_can_be_read() {
        let packet = read_content(&FRAME).unwrap().packet;
        let mut writer = LatmWriter::new(&[0x11, 0x90]).unwrap();
        let first = writer.frame(&packet).unwrap();
        // The rest of the last byte was not empty in the old one.
        let whole = 9;
        assert_eq!(first[HEADER_BYTES..][..whole], FRAME[..whole]);
        assert_eq!(rate_of(&first), Some(48_000));
        for len in [1, 254, 255, 256, 1500] {
            let packet = vec![0xa5; len];
            let data = writer.frame(&packet).unwrap();
            let frame = Frame::parse(&data, 0).unwrap();
            assert_eq!(frame.end(), data.len() as u64);
            let content = read_content(&data[HEADER_BYTES..]).unwrap();
            assert_eq!(content.packet, packet);
            assert!(content.config.is_none());
            assert_eq!(rate_of(&data), None);
        }
        let described = (0..40).filter(|_| rate_of(&writer.frame(&packet).unwrap()).is_some());
        assert_eq!(described.count(), 2);
        writer.frame(&[0; 9000]).unwrap_err();
    }

    #[test]
    fn headers_tell_the_length_of_the_rest() {
        let frame = Frame::parse(&[0x56, 0xe0, 0x8b], 7).unwrap();
        assert_eq!(frame.end(), 7 + 3 + 0x8b);
        assert!(Frame::parse(&[0x56, 0xc0, 0x8b], 0).is_none());
        assert!(Frame::parse(&[0x56, 0xe0, 1], 0).is_none());
    }

    #[test]
    fn lost_frames_are_counted_by_the_times() {
        /// Of a frame with 48 kHz.
        const FRAME_TIME: u64 = 1920;
        let frame = |index: u64, is_behind_loss| Frame {
            offset: index * 100,
            bytes: 97,
            number: 0,
            is_behind_loss,
        };
        let told = |place, frames: u64, is_behind_loss| ToldTime {
            place,
            time: ((1 << 33) - FRAME_TIME + frames * FRAME_TIME) % (1 << 33),
            is_behind_loss,
            bytes_per_second: 0,
        };
        let numbers = |losses: &[u64], times: &[ToldTime]| -> Vec<u64> {
            let mut frames: Vec<_> = (0..6).map(|index| frame(index, losses.contains(&index))).collect();
            number(&mut frames, times, 48_000, &Cancel::default()).unwrap();
            frames.iter().map(|frame| frame.number).collect()
        };
        assert_eq!(
            numbers(&[], &[told(0, 0, false), told(300, 5, false)]),
            [0, 1, 2, 3, 4, 5]
        );
        assert_eq!(
            numbers(&[], &[told(0, 0, false), told(250, 5, true)]),
            [0, 1, 2, 5, 6, 7]
        );
        assert_eq!(
            numbers(&[2], &[told(0, 0, false), told(400, 6, false)]),
            [0, 1, 4, 5, 6, 7]
        );
        assert_eq!(numbers(&[2], &[told(0, 0, false)]), [0, 1, 2, 3, 4, 5]);
        assert_eq!(
            numbers(&[2], &[told(0, 0, false), told(300, 1 << 20, false)]),
            [0, 1, 2, 3, 4, 5]
        );
    }
}
