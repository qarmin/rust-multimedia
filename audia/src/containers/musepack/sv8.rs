//! Version 8: packets with a name of two letters and their length, some of them with up to 16384 frames of sound.

use alloc::borrow::Cow;
use core::ops::Range;

use super::track;
use crate::{
    codecs::musepack::header::{DELAY, FRAME_SAMPLES, Header8, split_number},
    containers::{ContainerFormat, Demuxer},
    error::{Error, Result},
    input::Input,
    media::{Codec, Packet, Track, Trim},
    problem::{Problem, Problems},
};

pub(super) const MAGIC: [u8; 4] = *b"MPCK";
const HEADER: [u8; 2] = *b"SH";
pub(super) const SOUND: [u8; 2] = *b"AP";
pub(super) const END: [u8; 2] = *b"SE";
const CHECKSUM_BYTES: usize = 4;
/// Longest header of a packet: its name and a length of 63 bits, 7 in each byte.
const PACKET_HEADER_BYTES: usize = 11;
const MOST_HEADER_BYTES: u64 = 64;

#[derive(Debug)]
pub(super) struct Sv8Demuxer<'a> {
    input: Input<'a>,
    tracks: [Track; 1],
    /// Behind the description.
    start: u64,
    end: u64,
    offset: u64,
    is_over: bool,
    /// In samples from the start of the first frame.
    time: u64,
    packet_samples: u64,
    /// Decoded ones that are needed for the whole stream, when its length is known.
    samples: Option<u64>,
    /// Decoded ones at the start that are not to be played.
    lead: u64,
    problems: Problems,
}

/// Name, place of the content and end of a packet.
pub(super) fn read_header(input: &mut Input<'_>, offset: u64, end: u64) -> Result<([u8; 2], Range<u64>)> {
    if offset >= end {
        return Err(Error::truncated("the end of the stream of Musepack is missing", end));
    }
    let header = input.up_to(offset, PACKET_HEADER_BYTES)?;
    let broken = || Error::damaged("a packet of Musepack is broken", offset);
    let (name, rest) = header.split_first_chunk().ok_or_else(broken)?;
    let (bytes, content) = split_number(rest).ok_or_else(broken)?;
    let header_bytes = (header.len() - content.len()) as u64;
    if !name.iter().all(u8::is_ascii_uppercase) || bytes < header_bytes {
        return Err(broken());
    }
    if bytes > end - offset {
        return Err(Error::truncated("the file ends inside a packet of Musepack", end));
    }
    Ok((*name, offset + header_bytes..offset + bytes))
}

impl<'a> Sv8Demuxer<'a> {
    pub(super) fn open(mut input: Input<'a>, start: u64, end: u64) -> Result<Self> {
        const WHAT: &str = "the description of Musepack";
        let mut problems = Problems::default();
        let mut offset = start + MAGIC.len() as u64;
        let content = loop {
            let (name, content) = read_header(&mut input, offset, end)?;
            match name {
                HEADER => break content,
                SOUND | END => return Err(Error::damaged("Musepack without a description", offset)),
                _ => offset = content.end,
            }
        };
        let len = content.end - content.start;
        if len > MOST_HEADER_BYTES {
            return Err(Error::damaged("the description of Musepack is too long", offset));
        }
        let data = input.exactly(content.start, len as usize, WHAT)?;
        let (checksum, data) = data
            .split_first_chunk::<CHECKSUM_BYTES>()
            .ok_or_else(|| Error::damaged("the description of Musepack is too short", offset))?;
        if crc32fast::hash(data) != u32::from_be_bytes(*checksum) {
            let error = Error::damaged("the checksum of the description of Musepack is wrong", offset);
            problems.push(Problem::of_container(&error));
        }
        let header = Header8::parse(data, content.start + CHECKSUM_BYTES as u64)?;
        let config = data.to_vec();
        let limits = input.control().limits;
        if header.form.channels > limits.max_channels {
            return Err(Error::limit("the number of channels", limits.max_channels));
        }
        let played = header.samples.map(|samples| samples.saturating_sub(header.silence));
        Ok(Self {
            input,
            tracks: [track(Codec::Musepack8, config, header.form, played, end - content.end)],
            start: content.end,
            end,
            offset: content.end,
            is_over: false,
            time: 0,
            packet_samples: header.packet_frames * FRAME_SAMPLES,
            samples: header.samples.map(|samples| samples.saturating_add(DELAY)),
            lead: header.silence.saturating_add(DELAY),
            problems,
        })
    }

    /// The place of the next packet with sound.
    fn next_sound(&mut self) -> Result<Option<Range<u64>>> {
        while !self.is_over {
            let found = read_header(&mut self.input, self.offset, self.end);
            // Nothing tells where the next packet begins.
            self.is_over = !matches!(&found, Ok((name, _)) if *name != END);
            let (name, content) = found?;
            let offset = self.offset;
            self.offset = content.end;
            match name {
                // Behind the end nothing is played.
                SOUND if self.samples.is_some_and(|samples| samples <= self.time) => {}
                SOUND => {
                    self.time = self.time.saturating_add(self.packet_samples);
                    return Ok(Some(content));
                }
                END if self.samples.is_some_and(|samples| samples > self.time) => {
                    return Err(Error::damaged("packets of Musepack are missing", offset));
                }
                _ => {}
            }
        }
        Ok(None)
    }
}

impl Demuxer for Sv8Demuxer<'_> {
    fn format(&self) -> ContainerFormat {
        ContainerFormat::Musepack
    }

    fn source_size(&self) -> u64 {
        self.input.size()
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        let time = self.time;
        let Some(content) = self.next_sound()? else {
            return Ok(None);
        };
        let left = self
            .samples
            .map_or(self.packet_samples, |samples| samples.saturating_sub(time));
        // The last packet has only the frames that are needed.
        let duration = left.div_ceil(FRAME_SAMPLES).saturating_mul(FRAME_SAMPLES);
        let duration = duration.min(self.packet_samples);
        let limit = self.input.control().limits.max_packet_bytes;
        let len = content.end - content.start;
        if len > limit as u64 {
            return Err(Error::limit("the size of a packet", limit).at_offset(content.start));
        }
        let data = self.input.exactly(content.start, len as usize, "a packet")?;
        Ok(Some(Packet {
            track: 0,
            offset: content.start,
            time: Some(time.cast_signed().saturating_sub_unsigned(self.lead)),
            duration: self.samples.map(|_| duration),
            trim: Trim {
                start: self.lead.saturating_sub(time).min(duration) as u32,
                end: duration.saturating_sub(left) as u32,
            },
            new_track: None,
            data: Cow::Borrowed(data),
        }))
    }

    fn seek(&mut self, _track: u32, time: i64) -> Result<()> {
        let time = u64::try_from(time).unwrap_or(0).saturating_add(self.lead);
        let mut last = (self.start, 0);
        (self.offset, self.time, self.is_over) = (self.start, 0, false);
        while self.time <= time {
            let place = (self.offset, self.time);
            if self.next_sound()?.is_none() {
                break;
            }
            last = place;
        }
        (self.offset, self.time) = last;
        self.is_over = false;
        Ok(())
    }

    fn take_problems(&mut self) -> Problems {
        core::mem::take(&mut self.problems)
    }
}
