//! What both versions have in common: levels, steps and the way from the numbers of a frame to sound.

#![expect(clippy::indexing_slicing, reason = "all indexes are those of arrays of fixed size")]

use super::{CHANNELS, Fault};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{
    codecs::synthesis::{BANDS, BandSamples, MAX_SLOTS, SILENT_BANDS, Synthesis},
    lazy::LazyLock,
};

/// Samples of a band in a frame.
pub(super) const SLOTS: usize = 36;
pub(super) const PARTS: usize = 3;
const PART_SLOTS: usize = SLOTS / PARTS;
/// The filter takes a frame in two runs.
const RUNS: usize = SLOTS / MAX_SLOTS;
const RUN_SAMPLES: usize = MAX_SLOTS * BANDS;
pub(super) const FRAME_LEN: usize = SLOTS * BANDS;

/// How the samples of a band are coded: 0 for silence, `NOISE`, or the number of steps, from 1 to `MOST_QUANTIZER`.
pub(super) type Quantizer = i32;
pub(super) const NOISE: Quantizer = -1;
pub(super) const MOST_QUANTIZER: Quantizer = 17;
/// From this one on samples are plain numbers with one bit less than the quantizer.
pub(super) const FIRST_PLAIN: Quantizer = 8;

/// The largest value of a sample; there are as many below 0.
pub(super) const fn largest(quantizer: Quantizer) -> i32 {
    match quantizer {
        ..=0 => 0,
        1..=4 => quantizer,
        _ => (1 << (quantizer - 2)) - 1,
    }
}

/// Distance of two values when the whole range goes from -1 to 1.
fn step(quantizer: Quantizer) -> f32 {
    /// Sum of four bytes of random bits, less its mean.
    const LARGEST_NOISE: f32 = 510.0;
    if quantizer == NOISE {
        3_f32.sqrt() / LARGEST_NOISE
    } else {
        2.0 / (2 * largest(quantizer) + 1) as f32
    }
}

/// Of a part of a band, in steps downwards from a bit above full scale; `None` as long as it is not known after a seek.
pub(super) type Level = Option<i16>;
/// Levels of the three parts of a band.
pub(super) type Levels = [Level; PARTS];

const LEVELS: core::ops::RangeInclusive<i32> = -127..=128;

pub(super) fn checked_level(level: i32) -> Result<i16, Fault> {
    if LEVELS.contains(&level) {
        Ok(level as i16)
    } else {
        Err("a level of Musepack is out of range")
    }
}

fn factor(level: Level) -> f32 {
    static FACTORS: LazyLock<[f32; 256]> = LazyLock::new(|| {
        /// Ratio of two levels, a constant of libmpcdec.
        const RATIO: f64 = 0.832_980_664_765_826_7;
        core::array::from_fn(|index| RATIO.powi(LEVELS.start() - 1 + index as i32) as f32)
    });
    level.map_or(0.0, |level| {
        FACTORS[(i32::from(level) - LEVELS.start()) as usize & 0xff]
    })
}

/// Random numbers that only depend on the place in the file, so that a seek does not change the sound.
#[derive(Debug, Clone, Copy)]
pub(super) struct Noise(u64);

impl Noise {
    pub(super) fn new(time: Option<i64>) -> Self {
        Self(time.unwrap_or_default().cast_unsigned())
    }

    /// The generator `SplitMix64`; the values are spread like those of libmpcdec.
    pub(super) fn fill(&mut self, values: &mut [i32; SLOTS]) {
        const LARGEST: i32 = 510;
        for value in values {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mixed = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let mixed = (mixed ^ mixed >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
            let bytes = ((mixed >> 32) as u32).to_le_bytes();
            *value = bytes.into_iter().map(i32::from).sum::<i32>() - LARGEST;
        }
    }
}

/// The bands of a frame, and the filters that remember the ones before.
#[derive(Debug, Clone)]
pub(super) struct Bands {
    samples: [[BandSamples; RUNS]; CHANNELS],
    filters: [Synthesis; CHANNELS],
}

impl Default for Bands {
    fn default() -> Self {
        Self {
            samples: [[SILENT_BANDS; RUNS]; CHANNELS],
            filters: Default::default(),
        }
    }
}

impl Bands {
    pub(super) fn clear(&mut self) {
        self.samples = [[SILENT_BANDS; RUNS]; CHANNELS];
    }

    /// Forgets the frames before.
    pub(super) fn reset(&mut self) {
        self.filters = Default::default();
    }

    #[inline(always)]
    pub(super) fn set(
        &mut self,
        channel: usize,
        band: usize,
        quantizer: Quantizer,
        levels: Levels,
        values: &[i32; SLOTS],
    ) {
        let step = step(quantizer);
        for (part, values) in values.as_chunks::<PART_SLOTS>().0.iter().enumerate() {
            let scale = step * factor(levels[part]);
            let first = part * PART_SLOTS;
            for (index, &value) in values.iter().enumerate() {
                let slot = first + index;
                self.samples[channel][slot / MAX_SLOTS][band][slot % MAX_SLOTS] = value as f32 * scale;
            }
        }
    }

    /// Makes two channels of their middle and their difference.
    pub(super) fn separate(&mut self, band: usize) {
        let [first, second] = &mut self.samples;
        for (first, second) in first.iter_mut().zip(second) {
            for (first, second) in first[band].iter_mut().zip(&mut second[band]) {
                (*first, *second) = (*first + *second, *first - *second);
            }
        }
    }

    pub(super) fn play(&mut self, channel: usize, out: &mut [f32; FRAME_LEN]) {
        let runs = out.as_chunks_mut::<RUN_SAMPLES>().0;
        for (samples, out) in self.samples[channel].iter().zip(runs) {
            self.filters[channel].run(samples, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_is_as_loud_as_uniform_steps() {
        let mut noise = Noise::new(Some(-481));
        let mut sum = 0.0;
        const ROUNDS: usize = 2000;
        for _ in 0..ROUNDS {
            let mut values = [0; SLOTS];
            noise.fill(&mut values);
            sum += values
                .iter()
                .map(|&value| (value as f32 * step(NOISE)).powi(2))
                .sum::<f32>();
        }
        // The mean square of four bytes is 4 * (256^2 - 1) / 12.
        let expected = 4.0 * 65535.0 / 12.0 * step(NOISE).powi(2);
        let found = sum / (ROUNDS * SLOTS) as f32;
        assert!((found / expected - 1.0).abs() < 0.02, "{found} {expected}");
    }

    #[test]
    fn levels_begin_a_bit_above_full_scale() {
        assert!((factor(Some(1)) - 1.0).abs() < 1e-7);
        assert!((factor(Some(0)) - 1.200_508).abs() < 1e-6);
        assert!(factor(Some(128)) < 1e-9 && factor(Some(-127)) > 1e10);
        assert_eq!(factor(None), 0.0);
        assert!(checked_level(129).is_err() && checked_level(-128).is_err());
    }
}
