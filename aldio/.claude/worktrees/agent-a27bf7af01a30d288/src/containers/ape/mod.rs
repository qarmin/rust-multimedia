//! Monkey's Audio: a header, the offsets of all frames, the start of the original file, and frames of some seconds.
//!
//! The frames are one stream of 32-bit words with their lowest byte first, but its bytes are read from the highest one on. Frames begin at any byte of this stream, so packets are copies in the order of reading.

mod header;
#[cfg(feature = "repair")]
mod writer;

use std::borrow::Cow;

pub(crate) use self::header::Header;
use self::header::{OFFSET_BYTES, WHAT};
#[cfg(feature = "repair")]
pub(crate) use self::writer::ApeWriter;
use super::{ContainerFormat, Demuxer, foreign_tags};
use crate::{
    codecs::ape::write_config,
    error::{Error, Result},
    input::Input,
    media::{Codec, Packet, TimeBase, Track, Trim},
    problem::{Problem, Problems},
    samples::{Channels, SampleFormat},
};

const WORD_BYTES: u64 = 4;

/// A frame with its place in the stream of words.
#[derive(Debug, Clone, Copy)]
struct Frame {
    start: u64,
    bytes: u32,
    /// In samples, as the duration.
    time: u64,
    duration: u32,
}

/// Changes between the order of the file and that of reading. `data` begins and ends with whole words.
pub(crate) fn turn_words(data: &mut [u8]) {
    for word in data.as_chunks_mut::<{ WORD_BYTES as usize }>().0 {
        word.reverse();
    }
}

#[derive(Debug)]
pub(crate) struct ApeDemuxer<'a> {
    input: Input<'a>,
    pub(crate) header: Header,
    pub(crate) tracks: [Track; 1],
    frames: Vec<Frame>,
    next: usize,
    problems: Problems,
    /// Where the tags at the end begin.
    #[cfg(feature = "repair")]
    pub(crate) end: u64,
}

#[cfg(feature = "repair")]
impl<'a> ApeDemuxer<'a> {
    pub(crate) const fn input(&mut self) -> &mut Input<'a> {
        &mut self.input
    }

    /// Frames that the file should have.
    pub(crate) const fn told_frames(&self) -> usize {
        self.header.frames as usize
    }

    /// The end of the original file, when all of it is there.
    pub(crate) fn original_end(&mut self) -> Result<Option<Vec<u8>>> {
        let bytes = u64::from(self.header.original_end_bytes);
        let start = match self.header.sound_bytes {
            Some(sound_bytes) => self.header.sound_start + sound_bytes,
            None => self.end.saturating_sub(bytes),
        };
        if start + bytes > self.end || start < self.header.sound_start || bytes > MOST_ORIGINAL_BYTES {
            return Ok(None);
        }
        self.input
            .take(start, bytes as usize, "the end of the original file")
            .map(Some)
    }

    /// Samples up to the end of the last frame that is there.
    pub(crate) fn packets_end(&self) -> u64 {
        self.frames
            .last()
            .map_or(0, |frame| frame.time + u64::from(frame.duration))
    }

    /// Whether a frame of the usual length has enough bytes for its samples. The length may be wrong in a damaged header.
    pub(crate) fn proves_frame_samples(&self) -> bool {
        const LEAST_BITS_PER_SAMPLE: u64 = 1;
        let samples = self.header.frame_samples;
        let mut full = self.frames.iter().filter(|frame| frame.duration == samples);
        full.any(|frame| u64::from(frame.bytes) * 8 >= u64::from(samples) * LEAST_BITS_PER_SAMPLE)
    }

    /// Whether the start of the original file can be kept.
    pub(crate) const fn has_original_start(&self) -> bool {
        self.header.original_start.end - self.header.original_start.start <= MOST_ORIGINAL_BYTES
    }
}

/// What programs keep of an original file.
#[cfg(feature = "repair")]
const MOST_ORIGINAL_BYTES: u64 = 8 << 20;

impl<'a> ApeDemuxer<'a> {
    pub(crate) fn open(mut input: Input<'a>, start: u64) -> Result<Self> {
        let mut problems = Problems::default();
        let header = Header::read(&mut input, start)?;
        let limits = input.control().limits;
        if header.channels > limits.max_channels {
            return Err(Error::limit("the number of channels", limits.max_channels));
        }
        let frame_bytes =
            u64::from(header.frame_samples) * u64::from(header.channels) * u64::from(header.bits.div_ceil(8));
        if frame_bytes > limits.max_packet_bytes as u64 {
            return Err(Error::limit("the sound of a frame", limits.max_packet_bytes));
        }

        let file_end = foreign_tags::trailing_start(&mut input)?.max(start);
        let sound_end = match header.sound_bytes {
            Some(bytes) => header.sound_start.saturating_add(bytes),
            None => file_end
                .saturating_sub(header.original_end_bytes.into())
                .max(header.sound_start.min(file_end)),
        };
        let frames = find_frames(&mut input, &header, start, sound_end, file_end, &mut problems)?;
        let coded_bytes = frames.iter().map(|frame| u64::from(frame.bytes)).sum();
        let track = Track {
            id: 0,
            codec: Codec::Ape,
            sample_rate: header.sample_rate,
            channels: Channels::new(header.channels),
            sample_format: if header.is_float() {
                SampleFormat::F32
            } else {
                SampleFormat::Int {
                    bits: header.bits as u8,
                }
            },
            time_base: TimeBase::of_samples(header.sample_rate),
            samples: Some(header.samples()),
            coded_bytes: Some(coded_bytes),
            codec_config: write_config(header.version, header.level),
        };
        Ok(Self {
            input,
            header,
            tracks: [track],
            frames,
            next: 0,
            problems,
            #[cfg(feature = "repair")]
            end: file_end,
        })
    }
}

/// Reads the table of offsets. A frame whose own offset is wrong is left out, the one before it goes up to the next right one.
fn find_frames(
    input: &mut Input<'_>,
    header: &Header,
    start: u64,
    sound_end: u64,
    file_end: u64,
    problems: &mut Problems,
) -> Result<Vec<Frame>> {
    const PIECE_BYTES: usize = 1 << 16;
    let cancel = input.control().cancel.clone();
    let max_packet_bytes = input.control().limits.max_packet_bytes;
    let table_bytes = u64::from(header.frames) * OFFSET_BYTES as u64;
    if table_bytes > header.table.end - header.table.start {
        return Err(Error::damaged(
            "the offsets of the frames are missing",
            header.table.start,
        ));
    }
    if header.table.start + table_bytes > file_end {
        return Err(Error::truncated("the file ends in the offsets of the frames", file_end));
    }

    let mut frames: Vec<Frame> = Vec::new();
    // Offsets have 32 bits, so they begin anew every 4 GiB.
    let (mut last, mut wraps) = (0_u32, 0_u64);
    let mut last_start = header.sound_start;
    let (mut wrong, mut first_missing) = (None, None);
    for place in (0..table_bytes).step_by(PIECE_BYTES) {
        cancel.check()?;
        let len = (table_bytes - place).min(PIECE_BYTES as u64) as usize;
        let piece = input.exactly(header.table.start + place, len, WHAT)?;
        for (index, offset) in (place / OFFSET_BYTES as u64..).zip(piece.as_chunks::<OFFSET_BYTES>().0) {
            let offset = u32::from_le_bytes(*offset);
            let has_wrapped = offset < last && sound_end - start > (wraps + 1) << 32;
            let frame_start = start + (((wraps + u64::from(has_wrapped)) << 32) | u64::from(offset));
            // Older files do not tell where the sound ends.
            if header.sound_bytes.is_none() && frame_start >= sound_end {
                first_missing.get_or_insert(index);
                continue;
            }
            if frame_start < last_start || frame_start >= sound_end || (index == 0 && frame_start != last_start) {
                wrong.get_or_insert(index);
                continue;
            }
            if frame_start >= file_end {
                first_missing.get_or_insert(index);
                continue;
            }
            wraps += u64::from(has_wrapped);
            (last, last_start) = (offset, frame_start);
            let is_last = index + 1 == u64::from(header.frames);
            frames.push(Frame {
                start: frame_start,
                bytes: 0,
                time: index * u64::from(header.frame_samples),
                duration: if is_last {
                    header.last_frame_samples
                } else {
                    header.frame_samples
                },
            });
        }
    }

    let mut end = sound_end.min(file_end);
    for frame in frames.iter_mut().rev() {
        frame.bytes = u32::try_from(end - frame.start).unwrap_or(u32::MAX);
        end = frame.start;
    }
    if frames.iter().any(|frame| frame.bytes as usize > max_packet_bytes) {
        return Err(Error::limit("the size of a frame", max_packet_bytes));
    }
    if let Some(index) = wrong {
        let place = header.table.start + index * OFFSET_BYTES as u64;
        problems.push(Problem::of_container(&Error::damaged(
            "the offset of a frame is wrong",
            place,
        )));
    }
    if sound_end > file_end || first_missing.is_some() {
        let missing = match first_missing {
            Some(index) => format!(
                "{} of {} frames are missing",
                u64::from(header.frames) - index,
                header.frames
            ),
            None => "the file ends inside of its last frame".to_owned(),
        };
        problems.push(Problem::of_container(&Error::truncated(missing, file_end)));
    }
    Ok(frames)
}

impl Demuxer for ApeDemuxer<'_> {
    fn format(&self) -> ContainerFormat {
        ContainerFormat::Ape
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
        self.next += 1;
        // Whole words around the frame. The last one may go beyond the end of a file that is cut off.
        let before = (frame.start - self.header.sound_start) % WORD_BYTES;
        let end = before + u64::from(frame.bytes);
        let len = end.next_multiple_of(WORD_BYTES) as usize;
        let mut data = self.input.up_to(frame.start - before, len)?.to_vec();
        data.resize(len, 0);
        turn_words(&mut data);
        data.truncate(end as usize);
        data.drain(..before as usize);
        Ok(Some(Packet {
            track: self.tracks[0].id,
            offset: frame.start,
            time: Some(frame.time.cast_signed()),
            duration: Some(frame.duration.into()),
            trim: Trim::default(),
            new_track: None,
            data: Cow::Owned(data),
        }))
    }

    fn seek(&mut self, _track: u32, time: i64) -> Result<()> {
        let time = u64::try_from(time).unwrap_or(0);
        self.next = self
            .frames
            .partition_point(|frame| frame.time <= time)
            .saturating_sub(1);
        Ok(())
    }

    fn take_problems(&mut self) -> Problems {
        std::mem::take(&mut self.problems)
    }
}
