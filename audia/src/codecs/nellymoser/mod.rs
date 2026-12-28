//! Nellymoser Asao, the codec for speech of Flash. A block of 64 bytes holds the levels of the bands once and two spectra.

mod share;
mod tables;

use self::tables::{BANDS, FIRST_LEVELS, STEPS, VALUES};
use super::Decoder;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{
    error::{Error, Result},
    low_bits::LowBitReader,
    mdct::Dct4,
    media::{Packet, Track},
    samples::{AudioBuffer, Channels},
};

pub(crate) const BLOCK_BYTES: usize = 64;
const SPECTRA: usize = 2;
/// New samples of a spectrum, and its values.
const SIZE: usize = 128;
/// Samples of a block.
pub(crate) const BLOCK_SAMPLES: usize = SPECTRA * SIZE;
/// Values that are coded, the highest ones are zero.
const LINES: usize = 124;
const FIRST_BITS: u32 = 6;
const STEP_BITS: u32 = 5;
/// Of a spectrum.
const CODE_BITS: i32 = 198;
/// Parts of a power of two in a level.
const LEVEL_UNIT: f32 = 2048.0;
/// 256 times as loud as the loudest samples.
const MOST_LEVEL: i32 = 24 * LEVEL_UNIT as i32;
const MOST_BYTES: usize = 1 << 18;

#[derive(Debug)]
pub(crate) struct NellymoserDecoder {
    sample_rate: u32,
    transform: Dct4,
    window: [f32; SIZE],
    /// The second half of the last spectrum, already with its window.
    rest: [f32; SIZE],
}

impl NellymoserDecoder {
    pub(crate) fn new(track: &Track) -> Self {
        // The encoder leaves a factor of eight, and samples have 16 bits.
        const SCALE: f32 = 1.0 / (8.0 * 32768.0);
        let turn = core::f32::consts::FRAC_PI_2 / SIZE as f32;
        Self {
            sample_rate: track.sample_rate,
            transform: Dct4::new(SIZE),
            window: core::array::from_fn(|index| ((index as f32 + 0.5) * turn).sin() * SCALE),
            rest: [0.0; SIZE],
        }
    }

    fn decode_block(
        &mut self,
        block: &[u8; BLOCK_BYTES],
        outputs: &mut [f32; BLOCK_SAMPLES],
    ) -> Result<(), &'static str> {
        let mut reader = LowBitReader::new(block);
        let levels = read_levels(&mut reader)?;
        let bits = share::share_out(&levels);
        let codes = reader.position();
        for (index, out) in outputs.as_chunks_mut::<SIZE>().0.iter_mut().enumerate() {
            let mut reader = LowBitReader::new(block);
            skip(&mut reader, codes + index * CODE_BITS as usize);
            // Lines without a code have a random sign. It depends only on the block, so that a seek gives the same sound.
            let mut noise = block
                .iter()
                .fold(index as u32 + 1, |state, &byte| next_random(state ^ u32::from(byte)));
            let mut spectrum = [0.0; SIZE];
            for (value, (&bits, &level)) in spectrum.iter_mut().zip(bits.iter().zip(&levels)) {
                let height = (level as f32 / LEVEL_UNIT).exp2();
                *value = height
                    * if bits == 0 {
                        noise = next_random(noise);
                        if noise >> 31 == 0 {
                            core::f32::consts::FRAC_1_SQRT_2
                        } else {
                            -core::f32::consts::FRAC_1_SQRT_2
                        }
                    } else {
                        let first = (1 << bits) - 2;
                        VALUES.get(first + reader.bits(bits) as usize).copied().unwrap_or(0.0)
                    };
            }
            self.transform.run(&mut spectrum);
            let mut rising = [0.0; SIZE];
            let last = self.rest;
            Dct4::unfold(&spectrum, &mut rising, &mut self.rest);
            for ((out, last), (value, window)) in out.iter_mut().zip(last).zip(rising.iter().zip(&self.window)) {
                *out = last + value * window;
            }
            for (value, window) in self.rest.iter_mut().zip(self.window.iter().rev()) {
                *value *= window;
            }
        }
        Ok(())
    }
}

const fn next_random(state: u32) -> u32 {
    state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223)
}

fn skip(reader: &mut LowBitReader<'_>, mut bits: usize) {
    while bits > 0 {
        let step = bits.min(LowBitReader::MAX_BITS as usize);
        reader.bits(step as u32);
        bits -= step;
    }
}

/// The level of every line.
fn read_levels(reader: &mut LowBitReader<'_>) -> Result<[i32; LINES], &'static str> {
    let mut levels = [0; LINES];
    let mut lines = levels.iter_mut();
    let mut level = 0;
    for (band, &size) in BANDS.iter().enumerate() {
        level += if band == 0 {
            FIRST_LEVELS.get(reader.bits(FIRST_BITS) as usize)
        } else {
            STEPS.get(reader.bits(STEP_BITS) as usize)
        }
        .copied()
        .unwrap_or(0);
        if level > MOST_LEVEL {
            return Err("a block tells impossible levels");
        }
        lines.by_ref().take(size.into()).for_each(|line| *line = level);
    }
    Ok(levels)
}

impl Decoder for NellymoserDecoder {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        if packet.data.len() > MOST_BYTES {
            return Err(Error::limit("the size of a packet of Nellymoser", MOST_BYTES).at_offset(packet.offset));
        }
        let (blocks, rest) = packet.data.as_chunks::<BLOCK_BYTES>();
        if blocks.is_empty() || !rest.is_empty() {
            return Err(Error::damaged("a packet does not hold whole blocks", packet.offset));
        }
        let samples = blocks.len() * BLOCK_SAMPLES;
        let mut channels = out.start_f32(self.sample_rate, Channels::new(1), samples);
        let outputs = channels.next().unwrap_or_default();
        for (index, (block, out)) in blocks
            .iter()
            .zip(outputs.as_chunks_mut::<BLOCK_SAMPLES>().0)
            .enumerate()
        {
            let offset = packet.offset + (index * BLOCK_BYTES) as u64;
            self.decode_block(block, out)
                .map_err(|what| Error::damaged(what, offset))?;
        }
        Ok(())
    }

    fn reset(&mut self) {
        self.rest = [0.0; SIZE];
    }

    fn preroll(&self) -> u32 {
        SIZE as u32
    }
}
