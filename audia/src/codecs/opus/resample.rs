//! From the sample rates of SILK to 48 kHz, with the filters of libopus 1.5.2 (`silk/resampler.c`, `resampler_rom.c` and `resampler_rom.h`, see `LICENSE_THIRD_PARTY`). RFC 6716 leaves them open, but only sound with their phase passes the test of the standard and fits to the transform in the hybrid mode.

use alloc::{vec, vec::Vec};

use super::silk::{
    Speed,
    fixed::{rounded, times, to_sample},
};

/// Three all-pass filters in a row for each of two samples that one becomes, with 16 bits behind the point.
const ALL_PASS: [[i32; 3]; 2] = [[1746, 14986, 39083], [6854, 25769, 55542]];
const TAPS: usize = 8;
const PHASES: usize = 12;
/// The first half of the filter for every twelfth of a sample, with 15 bits behind the point. The second half is that of the opposite place backwards.
const BETWEEN: [[i32; TAPS / 2]; PHASES] = [
    [189, -600, 617, 30567],
    [117, -159, -1070, 29704],
    [52, 221, -2392, 28276],
    [-4, 529, -3350, 26341],
    [-48, 758, -3956, 23973],
    [-80, 905, -4235, 21254],
    [-99, 972, -4222, 18278],
    [-107, 967, -3957, 15143],
    [-103, 896, -3487, 11950],
    [-91, 773, -2865, 8798],
    [-71, 611, -2143, 5784],
    [-46, 425, -1375, 2996],
];

/// Doubles the sample rate and then takes the samples of 48 kHz from between.
#[derive(Debug, Clone)]
pub(super) struct Upsampler {
    /// Samples that wait, so that all rates have the same delay.
    waiting: Vec<i16>,
    /// With 10 bits behind the point.
    memory: [[i32; 3]; 2],
    /// The last samples of the doubled rate.
    doubled: Vec<i16>,
    /// For each of the new samples that belong to an old one: where it begins in the last doubled ones, and its filter.
    filters: Vec<(usize, [i32; TAPS])>,
}

impl Upsampler {
    pub(super) fn new(speed: Speed) -> Self {
        const OUTPUT_PER_MILLISECOND: usize = 48;
        let delay = match speed {
            Speed::Narrow => 0,
            Speed::Medium => 4,
            Speed::Wide => 7,
        };
        let factor = OUTPUT_PER_MILLISECOND / speed.per_millisecond();
        let filters = (0..factor).map(|index| {
            let twelfths = 2 * PHASES * index / factor;
            let (first, last) = (
                BETWEEN.get(twelfths % PHASES),
                BETWEEN.get(PHASES - 1 - twelfths % PHASES),
            );
            let taps = first.into_iter().flatten().chain(last.into_iter().flatten().rev());
            let mut filter = [0; TAPS];
            for (to, tap) in filter.iter_mut().zip(taps) {
                *to = *tap;
            }
            (twelfths / PHASES, filter)
        });
        Self {
            waiting: vec![0; delay],
            memory: [[0; 3]; 2],
            doubled: vec![0; TAPS],
            filters: filters.collect(),
        }
    }

    pub(super) fn run(&mut self, samples: &[i16], out: &mut Vec<f32>) {
        let delay = self.waiting.len();
        self.waiting.extend_from_slice(samples);
        for &sample in self.waiting.iter().take(samples.len()) {
            for (memory, factors) in self.memory.iter_mut().zip(&ALL_PASS) {
                let mut value = i32::from(sample) << 10;
                for (memory, factor) in memory.iter_mut().zip(factors) {
                    let part = times(value - *memory, *factor);
                    let next = *memory + part;
                    *memory = value + part;
                    value = next;
                }
                self.doubled.push(to_sample(rounded(value, 10)));
            }
        }
        for window in self.doubled.windows(TAPS + 2).step_by(2) {
            for (start, filter) in &self.filters {
                let window = window.iter().skip(*start);
                let sum = window
                    .zip(filter)
                    .map(|(&sample, factor)| i32::from(sample) * factor)
                    .sum();
                out.push(f32::from(to_sample(rounded(sum, 15))) / 32768.0);
            }
        }
        self.waiting.drain(..self.waiting.len() - delay);
        self.doubled.drain(..self.doubled.len() - TAPS);
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::PI;

    use super::*;

    #[test]
    fn a_low_tone_comes_out_with_the_delay_of_the_standard() {
        const FREQUENCY: f64 = 400.0;
        let tone = |seconds: f64| (2.0 * PI * FREQUENCY * seconds).sin() as f32;
        for (speed, delay) in [(Speed::Narrow, 0.538), (Speed::Medium, 0.692), (Speed::Wide, 0.706)] {
            let rate = speed.per_millisecond() as f64 * 1000.0;
            let samples: Vec<_> = (0..800)
                .map(|index| (tone(f64::from(index) / rate) * 32767.0) as i16)
                .collect();
            let mut out = Vec::new();
            let mut upsampler = Upsampler::new(speed);
            for part in samples.chunks(80) {
                upsampler.run(part, &mut out);
            }
            assert_eq!(out.len(), samples.len() * 48 / speed.per_millisecond());
            for (index, value) in out.iter().enumerate().skip(200) {
                let expected = tone(index as f64 / 48_000.0 - delay / 1000.0);
                assert!((value - expected).abs() < 0.01, "{speed:?}: {value} {expected}");
            }
        }
    }
}
