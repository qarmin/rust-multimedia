//! Version 7: words of 32 bits, stored with the lowest byte first and read from the highest bit on. Behind the header every frame follows its length of 20 bits, at any bit.

use std::borrow::Cow;

use super::{FRAME_SAMPLES, SAMPLE_RATES, track};
use crate::{
    containers::{ContainerFormat, Demuxer},
    error::{Error, Result},
    input::Input,
    media::{Packet, Track, Trim},
    problem::Problems,
};

const WORD_BYTES: u64 = 4;
const WORD_BITS: u64 = 32;
const HEADER_WORDS: usize = 7;
/// The last word of the header has 8 bits with the version of the encoder, behind them the frames begin.
const FIRST_FRAME: u64 = 6 * WORD_BITS + 8;
const LENGTH_BITS: u64 = 20;
const CHANNELS: u16 = 2;

#[derive(Debug)]
pub(super) struct Sv7Demuxer<'a> {
    input: Input<'a>,
    tracks: [Track; 1],
    start: u64,
    /// In bits from the start, as the position.
    end: u64,
    position: u64,
    frames: u64,
    next: u64,
    /// Samples of the last frame that are not to be played.
    padding: u32,
}

impl<'a> Sv7Demuxer<'a> {
    pub(super) fn open(mut input: Input<'a>, start: u64, end: u64) -> Result<Self> {
        let header = input.exactly(start, HEADER_WORDS * WORD_BYTES as usize, "the header of Musepack")?;
        let mut words = header.as_chunks().0.iter().map(|word| u32::from_le_bytes(*word));
        let mut word = || words.next().unwrap_or(0);
        let (_version, frames, format) = (word(), u64::from(word()), word());
        let (_title_gain, _album_gain, ending) = (word(), word(), word());
        let rate_index = format >> 16 & 3;
        let sample_rate = SAMPLE_RATES.get(rate_index as usize).copied().unwrap_or_default();
        let (is_exact, last_samples) = (ending >> 31 != 0, u64::from(ending >> 20 & 0x7ff));
        let padding = match FRAME_SAMPLES.checked_sub(last_samples) {
            Some(padding) if is_exact && last_samples > 0 && frames > 0 => padding,
            None if is_exact => {
                return Err(Error::damaged("the last frame of Musepack is too long", start));
            }
            _ => 0,
        };
        let samples = frames * FRAME_SAMPLES - padding;
        Ok(Self {
            input,
            tracks: [track(
                "musepack7",
                sample_rate,
                CHANNELS,
                Some(samples),
                end.saturating_sub(start),
            )],
            start,
            end: end.saturating_sub(start) / WORD_BYTES * WORD_BITS,
            position: FIRST_FRAME,
            frames,
            next: 0,
            padding: padding as u32,
        })
    }

    /// Up to 32 bits.
    fn bits(&mut self, position: u64, count: u64) -> Result<u32> {
        let offset = self.start + position / WORD_BITS * WORD_BYTES;
        let bytes = self.input.up_to(offset, WORD_BYTES as usize * 2)?;
        let mut words = bytes.as_chunks().0.iter().map(|word| u32::from_le_bytes(*word));
        let mut word = || u64::from(words.next().unwrap_or(0));
        let both = word() << WORD_BITS | word();
        Ok((both << (position % WORD_BITS) >> (u64::from(u64::BITS) - count)) as u32)
    }

    /// Where the next frame lies, in bits.
    fn next_frame(&mut self) -> Result<Option<std::ops::Range<u64>>> {
        if self.next >= self.frames {
            return Ok(None);
        }
        let start = self.position + LENGTH_BITS;
        let end = if start <= self.end {
            start + u64::from(self.bits(self.position, LENGTH_BITS)?)
        } else {
            u64::MAX
        };
        if end > self.end {
            let missing = self.frames - self.next;
            self.next = self.frames;
            let place = self.start + self.end / 8;
            return Err(Error::truncated(
                format!("{missing} of {} frames are missing", self.frames),
                place,
            ));
        }
        self.position = end;
        self.next += 1;
        Ok(Some(start..end))
    }
}

/// Words turned around, from any bit on.
fn copy_bits(words: &[u8], skip: u32, bits: u64) -> Vec<u8> {
    let mut data = Vec::with_capacity(words.len());
    let mut words = words.as_chunks().0.iter().map(|word| u32::from_le_bytes(*word));
    let mut last = words.next().unwrap_or(0);
    for word in words.chain([0]) {
        let both = u64::from(last) << WORD_BITS | u64::from(word);
        data.extend(((both << skip >> WORD_BITS) as u32).to_be_bytes());
        last = word;
    }
    data.truncate(bits.div_ceil(8) as usize);
    if let Some(byte) = data.last_mut()
        && !bits.is_multiple_of(8)
    {
        *byte &= 0xff << (8 - bits % 8);
    }
    data
}

impl Demuxer for Sv7Demuxer<'_> {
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
        let index = self.next;
        let Some(frame) = self.next_frame()? else {
            return Ok(None);
        };
        let first_word = frame.start / WORD_BITS;
        let words = frame.end.div_ceil(WORD_BITS) - first_word;
        let offset = self.start + first_word * WORD_BYTES;
        let words = self.input.exactly(offset, (words * WORD_BYTES) as usize, "a frame")?;
        let data = copy_bits(words, (frame.start % WORD_BITS) as u32, frame.end - frame.start);
        Ok(Some(Packet {
            track: 0,
            offset,
            time: Some((index * FRAME_SAMPLES).cast_signed()),
            duration: Some(FRAME_SAMPLES),
            trim: Trim {
                start: 0,
                end: if index + 1 == self.frames { self.padding } else { 0 },
            },
            new_track: None,
            data: Cow::Owned(data),
        }))
    }

    fn seek(&mut self, _track: u32, time: i64) -> Result<()> {
        let frame = u64::try_from(time).unwrap_or(0) / FRAME_SAMPLES;
        let frame = frame.min(self.frames.saturating_sub(1));
        if frame < self.next {
            (self.next, self.position) = (0, FIRST_FRAME);
        }
        while self.next < frame {
            self.next_frame()?;
        }
        Ok(())
    }

    fn take_problems(&mut self) -> Problems {
        Problems::default()
    }
}
