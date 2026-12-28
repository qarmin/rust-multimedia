//! Version 7: words of 32 bits, stored with the lowest byte first and read from the highest bit on. Behind the header every frame follows its length of 20 bits, at any bit.

use alloc::{borrow::Cow, format, vec::Vec};

use super::track;
use crate::{
    codecs::musepack::header::{DELAY, FRAME_SAMPLES, Header7},
    containers::{ContainerFormat, Demuxer},
    error::{Error, Result},
    input::Input,
    media::{Codec, Packet, Track, Trim},
    problem::Problems,
};

pub(crate) const WORD_BYTES: u64 = 4;
pub(crate) const WORD_BITS: u64 = 32;
pub(super) const HEADER_WORDS: usize = 7;
/// The last word of the header has 8 bits with the version of the encoder, behind them the frames begin.
pub(crate) const FIRST_FRAME: u64 = 6 * WORD_BITS + 8;
pub(crate) const LENGTH_BITS: u64 = crate::codecs::musepack::LENGTH_BITS as u64;
/// Behind the last counted frame its used samples are told once more.
pub(crate) const LAST_SAMPLES_BITS: u64 = 11;

#[derive(Debug)]
pub(super) struct Sv7Demuxer<'a> {
    input: Input<'a>,
    tracks: [Track; 1],
    start: u64,
    /// In bits from the start, as the position.
    end: u64,
    position: u64,
    /// Those that the header counts.
    frames: u64,
    /// With one more when the delay moves the end of the sound behind the last counted frame.
    all_frames: u64,
    next: u64,
    /// Decoded samples of the last frame that are not to be played.
    padding: u32,
}

impl<'a> Sv7Demuxer<'a> {
    pub(super) fn open(mut input: Input<'a>, start: u64, end: u64) -> Result<Self> {
        let config = input.exactly(start, HEADER_WORDS * WORD_BYTES as usize, "the header of Musepack")?;
        let config = config.get(..Header7::BYTES).unwrap_or_default().to_vec();
        let header = Header7::parse(&config, start)?;
        let samples = header.samples();
        let decoded = if samples > 0 { samples + DELAY } else { 0 };
        let all_frames = header.all_frames();
        Ok(Self {
            input,
            tracks: [track(
                Codec::Musepack7,
                config,
                header.form,
                Some(samples),
                end.saturating_sub(start),
            )],
            start,
            end: end.saturating_sub(start) / WORD_BYTES * WORD_BITS,
            position: FIRST_FRAME,
            frames: header.frames,
            all_frames,
            next: 0,
            padding: (all_frames * FRAME_SAMPLES - decoded).min(FRAME_SAMPLES) as u32,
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

    /// Whether only the bits that fill the last word are left.
    fn is_at_fill(&mut self) -> Result<bool> {
        let left = self.end.saturating_sub(self.position);
        Ok(left < WORD_BITS && (left == 0 || self.bits(self.position, left)? == 0))
    }

    /// Where the next frame lies with its length in front of it, in bits. Nothing when the file ends before the frame behind the last counted one, which old programs may have left out.
    fn next_frame(&mut self) -> Result<Option<core::ops::Range<u64>>> {
        if self.next >= self.all_frames {
            return Ok(None);
        }
        if self.next == self.frames {
            self.position += LAST_SAMPLES_BITS;
            if self.is_at_fill()? {
                self.next += 1;
                return Ok(Some(self.end..self.end));
            }
        }
        let start = self.position;
        let end = if start + LENGTH_BITS <= self.end {
            start + LENGTH_BITS + u64::from(self.bits(start, LENGTH_BITS)?)
        } else {
            u64::MAX
        };
        if end > self.end {
            let missing = self.all_frames - self.next;
            self.next = self.all_frames;
            let place = self.start + self.end / 8;
            return Err(Error::truncated(
                format!("{missing} of {} frames are missing", self.all_frames),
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
            time: Some((index * FRAME_SAMPLES).cast_signed() - DELAY.cast_signed()),
            duration: Some(FRAME_SAMPLES),
            trim: Trim {
                start: if index == 0 { DELAY as u32 } else { 0 },
                end: if index + 1 == self.all_frames { self.padding } else { 0 },
            },
            new_track: None,
            data: Cow::Owned(data),
        }))
    }

    fn seek(&mut self, _track: u32, time: i64) -> Result<()> {
        let frame = u64::try_from(time.saturating_add_unsigned(DELAY)).unwrap_or(0) / FRAME_SAMPLES;
        let frame = frame.min(self.all_frames.saturating_sub(1));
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
