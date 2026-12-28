//! Makes samples of the spectrum of a block (clause 6.9.4).
#![expect(clippy::indexing_slicing, reason = "all lengths follow from the size of a block")]

use core::f64::consts::PI;

use super::header::BLOCK_SAMPLES;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{lazy::LazyLock, mdct::Dct4};

const HALF: usize = BLOCK_SAMPLES / 2;
/// The spectrum is half as strong as the sound, and has the other sign.
const SCALE: f32 = -2.0;

/// The window of Kaiser and Bessel that table 6.33 shows rounded.
static WINDOW: LazyLock<[f32; BLOCK_SAMPLES]> = LazyLock::new(|| {
    const ALPHA: f64 = 5.0;
    let half = BLOCK_SAMPLES as f64 / 2.0;
    let weights: [f64; BLOCK_SAMPLES + 1] = core::array::from_fn(|index| {
        let distance = (index as f64 - half) / half;
        bessel(PI * ALPHA * distance.mul_add(-distance, 1.0).max(0.0).sqrt())
    });
    let total: f64 = weights.iter().sum();
    let mut sum = 0.0;
    core::array::from_fn(|index| {
        sum += weights[index];
        (sum / total).sqrt() as f32
    })
});

/// The modified Bessel function of order 0.
fn bessel(x: f64) -> f64 {
    const TERMS: u32 = 60;
    let square = (x / 2.0).powi(2);
    let mut term = 1.0;
    let mut sum = 1.0;
    for index in 1..TERMS {
        term *= square / f64::from(index).powi(2);
        sum += term;
    }
    sum
}

#[derive(Debug, Clone)]
pub(super) struct Transform {
    long: Dct4,
    short: Dct4,
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            long: Dct4::new(BLOCK_SAMPLES),
            short: Dct4::new(HALF),
        }
    }
}

impl Transform {
    /// Replaces a spectrum by sound that begins with the end of the last block, `rest`, and keeps its own end there.
    pub(super) fn run(&mut self, lines: &mut [f32; BLOCK_SAMPLES], is_split: bool, rest: &mut [f32; BLOCK_SAMPLES]) {
        let mut start = [0.0; BLOCK_SAMPLES];
        let mut end = [0.0; BLOCK_SAMPLES];
        if is_split {
            let mut first: [f32; HALF] = core::array::from_fn(|index| lines[2 * index]);
            let mut second: [f32; HALF] = core::array::from_fn(|index| lines[2 * index + 1]);
            self.short.run(&mut first);
            self.short.run(&mut second);
            for index in 0..HALF {
                start[index] = first[index];
                start[BLOCK_SAMPLES - 1 - index] = -first[index];
                end[HALF - 1 - index] = -second[index];
                end[HALF + index] = -second[index];
            }
        } else {
            self.long.run(lines);
            Dct4::unfold(lines, &mut start, &mut end);
        }
        let window = &*WINDOW;
        for index in 0..BLOCK_SAMPLES {
            lines[index] = rest[index] + SCALE * start[index] * window[index];
            rest[index] = SCALE * end[index] * window[BLOCK_SAMPLES - 1 - index];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The definition of clause 7.2.3.2, turned around.
    fn direct(lines: &[f32; BLOCK_SAMPLES], is_split: bool) -> Vec<f64> {
        let part = |sample: usize, line: usize, size: usize, shift: f64| {
            let odd = (2 * line + 1) as f64;
            (PI / (2 * size) as f64 * (2 * sample + 1) as f64 * odd + PI / 4.0 * odd * (1.0 + shift)).cos()
        };
        (0..2 * BLOCK_SAMPLES)
            .map(|sample| {
                let sum: f64 = if is_split {
                    let half = sample / BLOCK_SAMPLES;
                    let shift = if half == 0 { -1.0 } else { 1.0 };
                    (0..HALF)
                        .map(|line| {
                            let value = f64::from(lines[2 * line + half]);
                            value * part(sample % BLOCK_SAMPLES, line, BLOCK_SAMPLES, shift)
                        })
                        .sum()
                } else {
                    (0..BLOCK_SAMPLES)
                        .map(|line| f64::from(lines[line]) * part(sample, line, 2 * BLOCK_SAMPLES, 0.0))
                        .sum()
                };
                -2.0 * sum
            })
            .collect()
    }

    #[test]
    fn agrees_with_the_definition() {
        let spectrum: [f32; BLOCK_SAMPLES] =
            std::array::from_fn(|line| ((line * 7919 + 13) % 211) as f32 / 211.0 - 0.5);
        for is_split in [false, true] {
            let mut lines = spectrum;
            let mut rest = [0.0; BLOCK_SAMPLES];
            Transform::default().run(&mut lines, is_split, &mut rest);
            let expected = direct(&spectrum, is_split);
            for index in 0..BLOCK_SAMPLES {
                let start = expected[index] * f64::from(WINDOW[index]);
                let end = expected[BLOCK_SAMPLES + index] * f64::from(WINDOW[BLOCK_SAMPLES - 1 - index]);
                assert!((f64::from(lines[index]) - start).abs() < 1e-3, "{is_split} {index}");
                assert!((f64::from(rest[index]) - end).abs() < 1e-3, "{is_split} {index}");
            }
        }
    }

    #[test]
    fn the_window_is_that_of_the_standard() {
        for (index, value) in [
            (0, 0.00014),
            (10, 0.00220),
            (100, 0.44030),
            (150, 0.87160),
            (200, 0.99558),
        ] {
            assert!((WINDOW[index] - value).abs() < 6e-6, "{index}: {}", WINDOW[index]);
        }
    }
}
