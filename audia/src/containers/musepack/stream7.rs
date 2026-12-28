//! Files of version 7 for those that write new ones: frames at any bit, and the words that hold them. All places are bits from the start of the file.

use alloc::{format, vec::Vec};

pub(crate) use super::sv7::{FIRST_FRAME, LAST_SAMPLES_BITS, LENGTH_BITS, WORD_BITS, WORD_BYTES};
use super::{sv7::HEADER_WORDS, track};
use crate::{
    bits::BitReader,
    codecs::musepack::header::{FRAME_SAMPLES, Header7},
    error::{Error, Result},
    input::Input,
    media::{Codec, Track},
    output::Output,
};

/// Most bits of a frame with its length.
const MOST_FRAME_BITS: u64 = LENGTH_BITS + (1 << LENGTH_BITS);
/// Read at once, more than a frame.
const WINDOW_BYTES: u64 = 1 << 18;

pub(crate) struct Stream7 {
    pub(crate) header: Header7,
    config: Vec<u8>,
    /// Version of the program that made the file.
    encoder: u8,
    /// Of the magic, in bytes.
    start: u64,
    /// From there to the end of the sound, in bytes.
    bytes: u64,
    /// By so many bytes, fewer than a word has, words begin later than they should.
    shift: u64,
    pub(crate) end: u64,
    /// Words turned around.
    window: Vec<u8>,
    window_start: u64,
}

impl Stream7 {
    /// `start` and `end` are bytes, as those of version 8.
    pub(crate) fn read(input: &mut Input<'_>, start: u64, end: u64) -> Result<Self> {
        let data = input.exactly(start, HEADER_WORDS * WORD_BYTES as usize, "the header of Musepack")?;
        let config = data.get(..Header7::BYTES).unwrap_or_default().to_vec();
        let encoder = data.last().copied().unwrap_or_default();
        Ok(Self {
            header: Header7::parse(&config, start)?,
            config,
            encoder,
            start,
            bytes: end.saturating_sub(start),
            shift: 0,
            end: end.saturating_sub(start) / WORD_BYTES * WORD_BITS,
            window: Vec::new(),
            window_start: 0,
        })
    }

    pub(crate) const fn shift(&self) -> u64 {
        self.shift
    }

    /// Behind missing bytes words may begin at other places. All places count from there on.
    pub(crate) fn set_shift(&mut self, shift: u64) {
        if self.shift != shift {
            self.shift = shift;
            self.end = self.bytes.saturating_sub(shift) / WORD_BYTES * WORD_BITS;
            self.window.clear();
        }
    }

    pub(crate) fn track(&self) -> Track {
        let samples = Some(self.header.samples());
        track(Codec::Musepack7, self.config.clone(), self.header.form, samples, 0)
    }

    /// Byte of the source with a bit.
    pub(crate) const fn offset_of(&self, position: u64) -> u64 {
        self.start + self.shift + position / WORD_BITS * WORD_BYTES
    }

    /// What lies at a place, at least a whole frame, from a bit of the first byte on.
    pub(crate) fn data_at(&mut self, input: &mut Input<'_>, position: u64) -> Result<(&[u8], u32)> {
        let position = position.min(self.end);
        let window_end = self.window_start + self.window.len() as u64 * 8;
        let needed = (position + MOST_FRAME_BITS).min(self.end);
        if position < self.window_start || needed > window_end {
            let first = position / WORD_BITS * WORD_BYTES;
            let len = (self.end / 8 - first).min(WINDOW_BYTES);
            self.window = input.take(self.start + self.shift + first, len as usize, "frames of Musepack")?;
            for word in self.window.as_chunks_mut::<{ WORD_BYTES as usize }>().0 {
                word.reverse();
            }
            self.window_start = first * 8;
        }
        let skip = position - self.window_start;
        let rest = self.window.get((skip / 8) as usize..).unwrap_or_default();
        Ok((rest, (skip % 8) as u32))
    }

    /// Where the frame at a place ends, `None` when the file ends before.
    pub(crate) fn end_of_frame(&mut self, input: &mut Input<'_>, position: u64) -> Result<Option<u64>> {
        if position + LENGTH_BITS > self.end {
            return Ok(None);
        }
        let (data, skip) = self.data_at(input, position)?;
        let mut reader = BitReader::new(data);
        reader.bits(skip);
        let end = position + LENGTH_BITS + reader.bits(LENGTH_BITS as u32);
        Ok((end <= self.end).then_some(end))
    }

    /// Whether only the bits that fill the last word are left.
    pub(crate) fn is_at_fill(&mut self, input: &mut Input<'_>, position: u64) -> Result<bool> {
        let left = self.end.saturating_sub(position);
        if left >= WORD_BITS {
            return Ok(false);
        }
        let (data, skip) = self.data_at(input, position)?;
        let mut reader = BitReader::new(data);
        reader.bits(skip);
        Ok(reader.bits(left as u32) == 0)
    }
}

/// Writes the header, and then every frame behind the one before.
pub(crate) struct Writer7<'w> {
    out: Output<'w>,
    /// Whole words that are not written yet.
    words: Vec<u8>,
    /// The start of the next word, in the lowest bits.
    rest: u64,
    rest_bits: u32,
    /// Those of the header that are still to come.
    counted: u32,
    /// `None` when it is already told behind the last counted frame.
    last_samples: Option<u64>,
}

impl<'w> Writer7<'w> {
    /// For a file of `frames`. `samples` are those to be played, when their number is exact.
    pub(crate) fn begin(out: Output<'w>, stream: &Stream7, frames: u64, samples: Option<u64>) -> Result<Self> {
        let counted = samples.map_or(frames, |samples| samples.div_ceil(FRAME_SAMPLES));
        let last_samples = samples.map(|samples| samples - counted.saturating_sub(1) * FRAME_SAMPLES);
        let counted =
            u32::try_from(counted).map_err(|_| Error::unsupported(format!("Musepack with {counted} frames")))?;
        let mut writer = Self {
            out,
            words: Header7::with_length(&stream.config, counted, last_samples),
            rest: 0,
            rest_bits: 0,
            counted,
            last_samples: Some(last_samples.unwrap_or(0)),
        };
        writer.push(stream.encoder.into(), 8);
        Ok(writer)
    }

    /// At most a word.
    fn push(&mut self, value: u64, count: u32) {
        self.rest = self.rest << count | value;
        self.rest_bits += count;
        if let Some(left) = self.rest_bits.checked_sub(WORD_BITS as u32) {
            let word = (self.rest >> left) as u32;
            self.words.extend(word.to_le_bytes());
            self.rest &= (1 << left) - 1;
            self.rest_bits = left;
        }
    }

    fn tell_last_samples(&mut self) {
        if let Some(samples) = self.last_samples.take() {
            self.push(samples, LAST_SAMPLES_BITS as u32);
        }
    }

    /// Content of a frame without its length, from a bit of the first byte on.
    pub(crate) fn frame(&mut self, data: &[u8], skip: u32, bits: usize) -> Result<()> {
        const MOST_WAITING: usize = 1 << 16;
        match self.counted.checked_sub(1) {
            Some(left) => self.counted = left,
            None => self.tell_last_samples(),
        }
        self.push(bits as u64, LENGTH_BITS as u32);
        let mut reader = BitReader::new(data);
        reader.bits(skip);
        let mut left = bits;
        while left > 0 {
            let count = left.min(WORD_BITS as usize);
            self.push(reader.bits(count as u32), count as u32);
            left -= count;
        }
        if self.words.len() >= MOST_WAITING {
            self.out.write(&self.words)?;
            self.words.clear();
        }
        Ok(())
    }

    /// Fills the last word and gives back the output for what follows the sound.
    pub(crate) fn finish(mut self) -> Result<Output<'w>> {
        self.tell_last_samples();
        if self.rest_bits > 0 {
            self.push(0, WORD_BITS as u32 - self.rest_bits);
        }
        self.out.write(&self.words)?;
        Ok(self.out)
    }
}
