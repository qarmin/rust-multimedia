//! Sound of any rate as one channel with few samples, all that a fingerprint needs.

use alloc::{format, vec, vec::Vec};

#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{
    error::{Error, Result},
    samples::{bessel, dot, sinc, window},
};

/// Samples per second behind it.
pub(super) const RATE: u32 = 11025;
/// Zero crossings of the filter on both sides together.
const CROSSINGS: f64 = 16.0;
/// Highest frequency as a part of what the lower rate can hold.
const CUTOFF: f64 = 0.8;
/// Places between two samples for which there is a filter.
const PHASES: u64 = 256;
/// Shape of the window of Kaiser.
const BETA: f64 = 9.0;
const MAX_RATE: u32 = 1 << 20;

#[derive(Debug, Clone)]
pub(super) struct Resampler {
    rate: u64,
    /// One filter for each phase, `taps` values each.
    filters: Vec<f32>,
    taps: usize,
    /// Samples that a filter still needs.
    kept: Vec<f32>,
    /// Number of the first sample in `kept`, half a filter in front of the sound being the first ones.
    first: u64,
    /// Samples given out.
    count: u64,
}

impl Resampler {
    pub(super) fn new(rate: u32) -> Result<Self> {
        if rate > MAX_RATE {
            return Err(Error::unsupported(format!("a fingerprint at {rate} Hz")));
        }
        let rate = rate.max(1);
        let scale = (f64::from(RATE) / f64::from(rate)).min(1.0) * CUTOFF;
        let taps = (CROSSINGS / scale).ceil() as usize;
        let middle = (taps / 2) as f64;
        let edge = bessel(BETA);
        let mut filters = Vec::with_capacity(taps * PHASES as usize);
        for phase in 0..PHASES {
            let shift = phase as f64 / PHASES as f64;
            let values: Vec<_> = (0..taps)
                .map(|tap| {
                    let place = tap as f64 - middle - shift;
                    sinc(place * scale) * (window(place / (taps as f64 / 2.0), BETA) / edge)
                })
                .collect();
            let sum: f64 = values.iter().sum();
            filters.extend(values.iter().map(|value| (value / sum) as f32));
        }
        Ok(Self {
            rate: u64::from(rate),
            filters,
            taps,
            kept: vec![0.0; taps / 2],
            first: 0,
            count: 0,
        })
    }

    /// Takes samples of one channel and appends new ones to `out`.
    pub(super) fn push(&mut self, samples: impl IntoIterator<Item = f32>, out: &mut Vec<f32>) {
        self.kept.extend(samples);
        loop {
            // Rounded down to a phase.
            let place = self.count * self.rate * PHASES / u64::from(RATE);
            let (sample, phase) = (place / PHASES, (place % PHASES) as usize);
            let start = (sample - self.first) as usize;
            let Some(samples) = self.kept.get(start..start + self.taps) else {
                let done = start.min(self.kept.len());
                self.kept.drain(..done);
                self.first += done as u64;
                return;
            };
            let filter = self.filters.get(phase * self.taps..).unwrap_or_default();
            out.push(dot(samples, filter));
            self.count += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use core::f64::consts::PI;

    use super::*;

    #[test]
    fn a_tone_stays_a_tone() {
        for rate in [8000, 11025, 44100, 48000, 192_000] {
            let tone = |rate: u32, index: usize| (2.0 * PI * 1000.0 * index as f64 / f64::from(rate)).sin() as f32;
            let mut resampler = Resampler::new(rate).unwrap();
            let mut out = Vec::new();
            for part in (0..rate as usize).collect::<Vec<_>>().chunks(777) {
                resampler.push(part.iter().map(|&index| tone(rate, index)), &mut out);
            }
            assert!(out.len().abs_diff(RATE as usize) < 40, "{rate}: {}", out.len());
            for (index, &sample) in out.iter().enumerate().skip(100) {
                assert!((sample - tone(RATE, index)).abs() < 0.02, "{rate}: {index}");
            }
        }
    }
}
