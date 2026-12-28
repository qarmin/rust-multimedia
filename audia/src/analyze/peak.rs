//! The highest point of the wave between the samples, as in annex 2 of ITU-R BS.1770: the sound is raised to four times its rate.

use alloc::{vec, vec::Vec};
use core::f64::consts::PI;

#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::lazy::LazyLock;

const TAPS: usize = 24;
/// Places between two samples at which the wave is computed.
const PLACES: usize = 3;
/// Samples that are looked at together.
const STRIDE: usize = 64;

struct Interpolation {
    taps: [[f32; TAPS]; PLACES],
    /// The wave cannot get higher than this times the largest sample.
    most: f32,
}

static INTERPOLATION: LazyLock<Interpolation> = LazyLock::new(|| {
    let taps = core::array::from_fn(|place| {
        // The first half of the taps lies before the place that is computed.
        let part = (place + 1) as f64 / (PLACES + 1) as f64;
        let tap = |index: usize| {
            let distance = index as f64 - (TAPS / 2 - 1) as f64 - part;
            let turn = 2.0 * PI * distance / TAPS as f64;
            // Blackman's window.
            let window = 0.42 + 0.5 * turn.cos() + 0.08 * (2.0 * turn).cos();
            (PI * distance).sin() / (PI * distance) * window
        };
        let sum: f64 = (0..TAPS).map(tap).sum();
        core::array::from_fn(|index| (tap(index) / sum) as f32)
    });
    let sum = |taps: &[f32; TAPS]| taps.iter().map(|tap| tap.abs()).sum::<f32>();
    let most = taps.iter().map(sum).fold(0.0, f32::max);
    // A little more for rounding.
    Interpolation {
        taps,
        most: most * 1.001,
    }
});

/// For one channel.
pub(super) struct PeakMeter {
    /// Samples that are still needed, with silence before the first.
    samples: Vec<f32>,
}

impl Default for PeakMeter {
    fn default() -> Self {
        Self {
            samples: vec![0.0; TAPS - 1],
        }
    }
}

impl PeakMeter {
    /// Raises `peak` when the wave is higher.
    pub(super) fn push(&mut self, samples: &[f32], peak: &mut f32) {
        self.samples.extend_from_slice(samples);
        let ends = self.samples.len() - (TAPS - 1);
        for start in (0..ends).step_by(STRIDE) {
            let part = self.samples.get(start..).unwrap_or_default();
            let part = part.get(..STRIDE + TAPS - 1).unwrap_or(part);
            let largest = part.iter().fold(0.0_f32, |largest, sample| largest.max(sample.abs()));
            if largest * INTERPOLATION.most <= *peak {
                continue;
            }
            for window in part.windows(TAPS) {
                for taps in &INTERPOLATION.taps {
                    let value: f32 = window.iter().zip(taps).map(|(sample, tap)| sample * tap).sum();
                    *peak = peak.max(value.abs());
                }
            }
        }
        self.samples.drain(..ends);
    }

    pub(super) fn finish(&mut self, peak: &mut f32) {
        self.push(&[0.0; TAPS / 2], peak);
    }
}
