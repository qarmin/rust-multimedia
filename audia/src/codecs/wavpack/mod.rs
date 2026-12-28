//! `WavPack`, versions 4 and 5. A packet is all blocks for the same time, each with one or two channels. A block needs nothing of the ones before it.

mod block;
#[cfg(feature = "repair")]
pub(crate) mod good_part;
mod logarithm;
mod low_part;
mod numbers;
mod prediction;
#[cfg(feature = "repair")]
pub(crate) mod rewrite;
#[cfg(feature = "matroska")]
pub(crate) mod stripped;

use alloc::vec::Vec;
use core::slice::ChunksExactMut;

pub(crate) use block::{Block, MAGIC, PartKind, Parts, flag, verify};

use self::{
    low_part::{FloatForm, IntegerForm, LowBits},
    numbers::{Exactness, Numbers},
    prediction::Prediction,
};
use super::Decoder;
use crate::{
    error::{Error, Result},
    low_bits::LowBitReader,
    media::{Packet, Track},
    samples::{AudioBuffer, Channels, SampleFormat},
};

/// What is wrong with a block.
type Fault = &'static str;

const TOO_FEW: Fault = "a packet has fewer channels than its stream";

/// All blocks of a packet with what is wrong between them.
pub(crate) fn blocks(data: &[u8]) -> impl Iterator<Item = Result<(Block, &[u8], usize), Fault>> {
    let mut offset = 0;
    core::iter::from_fn(move || {
        let rest = data.get(offset..).filter(|rest| !rest.is_empty())?;
        let whole = Block::parse(rest).and_then(|block| Some((block, rest.get(..block.bytes as usize)?, offset)));
        offset = whole.map_or(data.len(), |(_, block, offset)| offset + block.len());
        Some(whole.ok_or("a packet has something else than whole blocks"))
    })
}

/// What a block says about its sound, with `N` channels that are coded.
struct Description<'a, const N: usize> {
    prediction: Prediction<N>,
    numbers: Numbers,
    exactness: Option<Exactness>,
    integers: IntegerForm,
    floats: FloatForm,
    low_bits: Option<LowBits<'a>>,
    sound: LowBitReader<'a>,
}

impl<'a, const N: usize> Description<'a, N> {
    fn read(block: &Block, data: &'a [u8]) -> Result<Self, Fault> {
        /// This version still has two more numbers for a correction here.
        const OLD_VERSION: u16 = 0x402;
        const WORD_BYTES: usize = 2;
        let is_hybrid = block.has(flag::HYBRID);
        let mut prediction = Prediction::default();
        let mut numbers = Numbers::default();
        let mut exactness = is_hybrid.then(Exactness::default);
        let mut integers = IntegerForm::default();
        let mut floats = FloatForm::default();
        let (mut low_bits, mut sound) = (None, None);
        for part in Parts::new(data) {
            let (kind, body) = part?;
            match kind {
                PartKind::Terms => prediction = Prediction::parse(body)?,
                PartKind::Weights => prediction.set_weights(body)?,
                PartKind::History => {
                    let unused = if is_hybrid && block.version == OLD_VERSION {
                        N * WORD_BYTES
                    } else {
                        0
                    };
                    prediction.set_history(body.get(unused..).unwrap_or_default())?;
                }
                PartKind::Levels => numbers = Numbers::parse::<N>(body)?,
                PartKind::Hybrid if is_hybrid => {
                    let (follows, balances) = (block.has(flag::FOLLOWS_LEVEL), block.has(flag::BALANCES));
                    exactness = Some(Exactness::parse::<N>(body, follows, balances)?);
                }
                PartKind::Integer => integers = IntegerForm::parse(body)?,
                PartKind::Float => floats = FloatForm::parse(body)?,
                PartKind::LowBits => low_bits = Some(LowBits::parse(body, false)?),
                PartKind::LimitedLowBits => low_bits = Some(LowBits::parse(body, true)?),
                PartKind::Sound => sound = Some(LowBitReader::new(body)),
                PartKind::Unknown => return Err("a block has a part of an unknown kind"),
                PartKind::Hybrid
                | PartKind::Correction
                | PartKind::Channels
                | PartKind::SampleRate
                | PartKind::Checksum
                | PartKind::OriginalFile
                | PartKind::Hash
                | PartKind::Other => {}
            }
        }
        Ok(Self {
            prediction,
            numbers,
            exactness,
            integers,
            floats,
            low_bits,
            sound: sound.ok_or("a block has no sound")?,
        })
    }
}

/// Makes the left and the right channel of joined ones, and returns the checksum of the samples.
fn separate<const N: usize>(block: &Block, frames: &mut [[i32; N]]) -> u32 {
    let is_joined = block.has(flag::JOINED);
    let mut checksum = u32::MAX;
    for frame in frames {
        if let Some([left, right]) = frame.first_chunk_mut()
            && is_joined
        {
            *right = right.wrapping_sub(*left >> 1);
            *left = left.wrapping_add(*right);
        }
        for &mut sample in frame {
            checksum = checksum.wrapping_mul(3).wrapping_add(sample.cast_unsigned());
        }
    }
    checksum
}

/// Samples of one block, reused from block to block.
#[derive(Debug)]
struct Room<const N: usize>(Vec<[i32; N]>);

impl<const N: usize> Default for Room<N> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<const N: usize> Room<N> {
    /// Decodes a block. Floating point stays in integers of the same bits; other samples still have to be shifted by what is returned.
    fn decode(&mut self, block: &Block, data: &[u8]) -> Result<u32, Fault> {
        let mut description = Description::<N>::read(block, data)?;
        self.0.resize(block.samples as usize, [0; N]);
        let frames = self.0.as_mut_slice();
        description
            .numbers
            .read(&mut description.sound, description.exactness.as_mut(), frames)?;
        description.prediction.undo(frames);

        if separate(block, frames) != block.checksum {
            return Err("the checksum of the samples of a block is wrong");
        }

        let samples = frames.as_flattened_mut();
        if block.is_float() {
            description.floats.apply(samples, description.low_bits)?;
            return Ok(0);
        }
        let mut shift = block.shift();
        let is_rounded = block.has(flag::HYBRID);
        if block.has(flag::HAS_LOW_BITS) {
            let integers = description.integers;
            shift = integers.add(samples, description.low_bits, block.width(), is_rounded, shift)?;
        }
        shift %= i32::BITS;
        if is_rounded {
            let highest = (i32::MAX >> (i32::BITS - block.width())) >> shift;
            for sample in samples {
                *sample = (*sample).clamp(!highest, highest);
            }
        }
        Ok(shift)
    }

    fn copy<T: Copy>(&self, planes: &mut ChunksExactMut<'_, T>, count: u16, convert: impl Fn(i32) -> T) -> Option<()> {
        for channel in 0..usize::from(count) {
            // One coded channel may be played as two.
            let channel = channel.min(N - 1);
            let samples = self.0.iter().filter_map(|frame| frame.get(channel));
            let plane = planes.next()?.iter_mut();
            plane.zip(samples).for_each(|(to, &sample)| *to = convert(sample));
        }
        Some(())
    }
}

enum Planes<'a> {
    Int(ChunksExactMut<'a, i32>),
    Float(ChunksExactMut<'a, f32>),
}

impl Planes<'_> {
    /// Writes the channels of a block, shifted up and then down again.
    fn fill<const N: usize>(&mut self, room: &Room<N>, count: u16, up: u32, down: u32) -> Option<()> {
        match self {
            Self::Int(planes) if up >= down => room.copy(planes, count, |sample| sample << (up - down)),
            Self::Int(planes) => room.copy(planes, count, |sample| sample >> (down - up)),
            Self::Float(planes) => room.copy(planes, count, |sample| f32::from_bits(sample.cast_unsigned())),
        }
    }
}

#[derive(Debug)]
pub(super) struct WavPackDecoder {
    sample_rate: u32,
    channels: Channels,
    format: SampleFormat,
    one: Room<1>,
    two: Room<2>,
}

impl WavPackDecoder {
    pub(super) fn new(track: &Track) -> Self {
        Self {
            sample_rate: track.sample_rate,
            channels: track.channels,
            format: track.sample_format,
            one: Room::default(),
            two: Room::default(),
        }
    }

    /// Returns the fault together with the offset of the block that has it.
    fn decode_packet(&mut self, data: &[u8], out: &mut AudioBuffer) -> Result<(), (Fault, usize)> {
        let (mut count, mut bits, mut first) = (0_u16, 0, None);
        for block in blocks(data) {
            let (block, _, offset) = block.map_err(|fault| (fault, 0))?;
            let first = *first.get_or_insert(block);
            if (block.samples, block.is_float(), block.width()) != (first.samples, first.is_float(), first.width()) {
                return Err(("the channels of a packet have different forms", offset));
            }
            count = count.saturating_add(block.channels());
            bits = bits.max(block.width().saturating_sub(block.shift()));
        }
        let first = first.ok_or((TOO_FEW, 0))?;
        if count != self.channels.count() {
            return Err(("a packet has another number of channels than its stream", 0));
        }
        if let SampleFormat::Int { bits: usual } = self.format {
            bits = bits.max(usual.into()).min(first.width());
        }
        let bits = bits.max(1);
        let len = first.samples as usize;
        let mut planes = if first.is_float() {
            Planes::Float(out.start_f32(self.sample_rate, self.channels, len))
        } else {
            Planes::Int(out.start_int(self.sample_rate, self.channels, bits as u8, len))
        };
        // Zeros at the end of all samples are not part of the native form.
        let down = first.width() - bits;
        for block in blocks(data) {
            let (block, data, offset) = block.map_err(|fault| (fault, 0))?;
            let at = |fault| (fault, offset);
            verify(&block, data).map_err(at)?;
            let channels = block.channels();
            let is_filled = if block.is_coded_as_one() {
                let up = self.one.decode(&block, data).map_err(at)?;
                planes.fill(&self.one, channels, up, down)
            } else {
                let up = self.two.decode(&block, data).map_err(at)?;
                planes.fill(&self.two, channels, up, down)
            };
            is_filled.ok_or((TOO_FEW, offset))?;
        }
        Ok(())
    }
}

impl Decoder for WavPackDecoder {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        if Block::parse(&packet.data).is_some_and(|block| block.has(flag::DSD)) {
            return Err(Error::unsupported("WavPack with DSD"));
        }
        self.decode_packet(&packet.data, out)
            .map_err(|(fault, offset)| Error::damaged(fault, packet.offset + offset as u64))
    }

    fn reset(&mut self) {}
}
