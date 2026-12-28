//! Filters and what else both bands need.

use super::tables::JOINING;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

/// Shapes a flat sound as the voice does, with the coefficients of the last subframe.
#[derive(Debug, Clone)]
pub(super) struct Voice<const N: usize> {
    pub(super) filter: [f32; N],
    memory: [f32; N],
}

impl<const N: usize> Default for Voice<N> {
    fn default() -> Self {
        Self {
            filter: [0.0; N],
            memory: [0.0; N],
        }
    }
}

impl<const N: usize> Voice<N> {
    pub(super) fn run(&mut self, samples: &mut [f32]) {
        for sample in samples {
            *sample += self.memory.first().copied().unwrap_or(0.0);
            let mut next = 0.0;
            for (memory, factor) in self.memory.iter_mut().zip(&self.filter).rev() {
                next = core::mem::replace(memory, next - factor * *sample);
            }
        }
    }

    /// The filter with its peaks made wider.
    pub(super) fn widened(&self, factor: f32) -> [f32; N] {
        let mut power = 1.0;
        self.filter.map(|value| {
            power *= factor;
            value * power
        })
    }

    /// Whether damaged packets have made the sound louder than numbers can tell.
    pub(super) fn is_broken(&self) -> bool {
        self.memory.iter().any(|value| !value.is_finite())
    }
}

/// Removes what lies below the voice.
#[derive(Debug, Clone)]
pub(super) struct HighPass {
    /// Numerator, then the denominator without its first value.
    factors: [f32; 5],
    memory: [f32; 2],
}

impl HighPass {
    const NARROW: [f32; 5] = [0.96446, -1.92879, 0.96446, -1.92683, 0.93071];
    const WIDE: [f32; 5] = [0.98645, -1.97277, 0.98645, -1.97226, 0.97332];

    pub(super) const fn new(is_wide: bool) -> Self {
        Self {
            factors: if is_wide { Self::WIDE } else { Self::NARROW },
            memory: [0.0; 2],
        }
    }

    pub(super) fn run(&mut self, samples: &mut [f32]) {
        let [b0, b1, b2, a1, a2] = self.factors;
        for sample in samples {
            let input = *sample;
            let output = b0 * input + self.memory[0];
            self.memory = [self.memory[1] + b1 * input - a1 * output, b2 * input - a2 * output];
            *sample = output;
        }
    }
}

const TAPS: usize = JOINING.len();
/// Of one band, in a frame of the ultra wide one.
const MOST_SAMPLES: usize = 320;

/// Makes one sound with twice the sample rate from two bands.
#[derive(Debug, Clone)]
pub(super) struct Joiner {
    /// The last samples of the band below less those of the one above.
    differences: [f32; TAPS - 1 + MOST_SAMPLES],
    sums: [f32; TAPS - 1 + MOST_SAMPLES],
}

impl Default for Joiner {
    fn default() -> Self {
        Self {
            differences: [0.0; TAPS - 1 + MOST_SAMPLES],
            sums: [0.0; TAPS - 1 + MOST_SAMPLES],
        }
    }
}

impl Joiner {
    /// `sound` begins with the band below and is twice as long as `high`.
    pub(super) fn run(&mut self, sound: &mut [f32], high: &[f32]) {
        let new = self.differences.iter_mut().zip(&mut self.sums).skip(TAPS - 1);
        for ((difference, sum), (low, high)) in new.zip(sound.iter().zip(high)) {
            *difference = low - high;
            *sum = low + high;
        }
        let differences = self.differences.array_windows::<TAPS>();
        let sums = self.sums.array_windows::<TAPS>();
        for ([even, odd], (differences, sums)) in sound.as_chunks_mut().0.iter_mut().zip(differences.zip(sums)) {
            let backwards = differences.iter().rev();
            *even = 2.0 * JOINING.iter().zip(backwards).map(|(a, b)| a * b).sum::<f32>();
            *odd = 2.0 * JOINING.iter().zip(sums).map(|(a, b)| a * b).sum::<f32>();
        }
        for memory in [&mut self.differences, &mut self.sums] {
            memory.copy_within(high.len()..high.len() + TAPS - 1, 0);
        }
    }
}

/// The random numbers of libspeex, so that noise is the same there.
#[derive(Debug, Clone)]
pub(super) struct Random(u32);

impl Default for Random {
    fn default() -> Self {
        Self(1000)
    }
}

impl Random {
    /// Evenly spread, with `level` as the root of the mean square.
    pub(super) fn next(&mut self, level: f32) -> f32 {
        const ONE: u32 = 1.0_f32.to_bits();
        const MANTISSA: u32 = (1 << 23) - 1;
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        3.4642 * level * (f32::from_bits(ONE | self.0 & MANTISSA) - 1.5)
    }
}

/// Never zero, so that it may be a divisor.
pub(super) fn level(samples: &[f32]) -> f32 {
    let energy: f32 = samples.iter().map(|value| value * value).sum();
    (0.1 + energy / samples.len() as f32).sqrt()
}
