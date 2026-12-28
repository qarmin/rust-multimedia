//! Loudness as in ITU-R BS.1770-4 and EBU Tech 3341 and 3342.

use alloc::{collections::VecDeque, vec, vec::Vec};
use core::{f64::consts::PI, fmt};

#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::samples::{AudioSpec, Speakers};

/// Steps of 20 ms, so short that the loudest 0.4 seconds are found wherever they begin.
const STEPS_IN_SECOND: u64 = 50;
/// Tenths of a second are enough for everything else.
const STEPS_IN_TENTH: usize = 5;
const MOMENTARY_TENTHS: usize = 4;
const SHORT_TENTHS: usize = 30;
const OFFSET: f64 = -0.691;
const ABSOLUTE_GATE: f64 = -70.0;
const RELATIVE_GATE: f64 = -10.0;
const RANGE_GATE: f64 = -20.0;
const RANGE_PERCENT: (usize, usize) = (10, 95);
/// Of loudspeakers at the sides.
const SURROUND: f64 = 1.41;
/// The rate for which the text gives its filters.
const TEXT_RATE: f64 = 48_000.0;
/// Below it hardly anything is left of the first filter.
const LEAST_RATE: u32 = 4000;
/// What `ReplayGain` 2.0 brings all music to.
const REPLAY_GAIN_LEVEL: f32 = -18.0;
/// The state of a filter below which it is silent. Smaller numbers would soon take the processor much longer.
const NOTHING: f64 = 1e-30;

/// Stages of the filter K: the head of a listener, and less sensitivity for low tones.
const FILTERS: [Biquad; 2] = [
    Biquad {
        b: [1.535_124_859_586_97, -2.691_696_189_406_38, 1.198_392_810_852_85],
        a: [-1.690_659_293_182_41, 0.732_480_774_215_85],
    },
    Biquad {
        b: [1.0, -2.0, 1.0],
        a: [-1.990_047_454_833_98, 0.990_072_250_366_21],
    },
];

/// All in LUFS, which is the same as LKFS. `None` for what is too short or silent.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Loudness {
    /// Of the whole sound, without its quiet parts. The programme loudness of EBU R 128.
    pub integrated: Option<f32>,
    /// The loudest 0.4 seconds.
    pub max_momentary: Option<f32>,
    /// The loudest 3 seconds.
    pub max_short_term: Option<f32>,
    /// How much louder loud parts are than quiet ones, in LU.
    pub range: Option<f32>,
}

impl Loudness {
    /// Decibels by which a player has to change the volume according to `ReplayGain` 2.0.
    pub fn replay_gain(&self) -> Option<f32> {
        self.integrated.map(|loudness| REPLAY_GAIN_LEVEL - loudness)
    }
}

/// Powers of every tenth of a second, from which the loudness of several files together can be told.
#[derive(Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub(super) struct Powers(Vec<f64>);

impl fmt::Debug for Powers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Powers of {} tenths", self.0.len())
    }
}

/// Loudness of sounds that follow each other. No window reaches from one into the next, and the loudest 0.4 seconds are not told, because tenths are too coarse for them.
pub(super) fn of_all(parts: &[&Powers]) -> Loudness {
    let momentary = parts.iter().flat_map(|part| means(&part.0, MOMENTARY_TENTHS));
    let mut short: Vec<_> = parts.iter().flat_map(|part| means(&part.0, SHORT_TENTHS)).collect();
    short.sort_by(f64::total_cmp);
    Loudness {
        integrated: gated_mean(momentary, RELATIVE_GATE).and_then(audible_level),
        max_momentary: None,
        max_short_term: short.last().copied().and_then(audible_level),
        range: range(&short),
    }
}

fn audible_level(power: f64) -> Option<f32> {
    (power > 0.0).then(|| level(power) as f32)
}

#[derive(Debug, Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
}

impl Biquad {
    /// The filter with the same response at another rate: back to the analog filter it stands for, then again the bilinear transform, so that the frequency at which it bends stays exact.
    fn at_rate(self, rate: f64) -> Self {
        let analog = |[c0, c1, c2]: [f64; 3]| [c0 + c1 + c2, 2.0 * (c0 - c2), c0 - c1 + c2];
        let [a1, a2] = self.a;
        let (over, under) = (analog(self.b), analog([1.0, a1, a2]));
        let bend = (under[0] / under[2]).sqrt();
        let frequency = bend.atan() / PI * TEXT_RATE;
        let scale = bend / (PI * frequency / rate).tan();
        let digital = |[c0, c1, c2]: [f64; 3]| {
            let (c1, c2) = (c1 * scale, c2 * scale * scale);
            [c0 + c1 + c2, 2.0 * (c0 - c2), c0 - c1 + c2]
        };
        let (b, a) = (digital(over), digital(under));
        Self {
            b: b.map(|value| value / a[0]),
            a: [a[1] / a[0], a[2] / a[0]],
        }
    }
}

struct Channel {
    weight: f64,
    states: [[f64; 2]; 2],
}

/// The filters for one form of the sound.
struct Filters {
    stages: [Biquad; 2],
    channels: Vec<Channel>,
    rate: u64,
    /// Samples of one channel before the current block.
    position: u64,
    len: u64,
    /// Sums of the squares in the steps that the current block touches, the first of which may have begun before it.
    sums: Vec<f64>,
}

impl Filters {
    /// Steps that are over when `samples` of one channel are.
    const fn steps(&self, samples: u64) -> u64 {
        samples * STEPS_IN_SECOND / self.rate
    }

    /// The first sample behind a step.
    const fn end_of(&self, step: u64) -> u64 {
        ((step + 1) * self.rate).div_ceil(STEPS_IN_SECOND)
    }
}

/// Collects the power of every tenth of a second.
#[derive(Default)]
pub(super) struct Meter {
    filters: Option<Filters>,
    /// Powers of the last steps, as many as 0.4 seconds have.
    recent: VecDeque<f64>,
    max_momentary: f64,
    /// Steps of the tenth that goes on.
    steps: usize,
    tenths: Vec<f64>,
}

impl Meter {
    /// Sound of another form follows. The step that is not complete is left out.
    pub(super) fn start(&mut self, spec: AudioSpec) {
        self.filters = (spec.sample_rate >= LEAST_RATE).then(|| Filters {
            stages: FILTERS.map(|filter| filter.at_rate(spec.sample_rate.into())),
            channels: weights(spec)
                .map(|weight| Channel {
                    weight,
                    states: [[0.0; 2]; 2],
                })
                .collect(),
            rate: spec.sample_rate.into(),
            position: 0,
            len: 0,
            sums: vec![0.0],
        });
    }

    /// The part of the current block that belongs to one channel.
    pub(super) fn push(&mut self, channel: usize, mut samples: &[f32]) {
        let Some(filters) = &mut self.filters else { return };
        filters.len = samples.len() as u64;
        let first = filters.steps(filters.position);
        let needed = filters.steps(filters.position + filters.len) - first + 1;
        filters.sums.resize(needed as usize, 0.0);
        let mut position = filters.position;
        let mut step = first;
        while !samples.is_empty() {
            let left = (filters.end_of(step) - position) as usize;
            let (now, later) = samples.split_at(left.min(samples.len()));
            if let Some(channel) = filters.channels.get_mut(channel)
                && let Some(sum) = filters.sums.get_mut((step - first) as usize)
                && channel.weight > 0.0
            {
                *sum += channel.weight * power(&filters.stages, &mut channel.states, now);
            }
            position += now.len() as u64;
            step += 1;
            samples = later;
        }
    }

    /// All channels of the block were given.
    pub(super) fn end_block(&mut self) {
        let Some(filters) = &mut self.filters else { return };
        let first = filters.steps(filters.position);
        let done = filters.steps(filters.position + filters.len) - first;
        for (sum, step) in filters.sums.iter().zip(first..first + done) {
            let begin = (step * filters.rate).div_ceil(STEPS_IN_SECOND);
            self.recent.push_back(sum / (filters.end_of(step) - begin) as f64);
            let newest = |count: usize| self.recent.iter().rev().take(count).sum::<f64>() / count as f64;
            if self.recent.len() == MOMENTARY_TENTHS * STEPS_IN_TENTH {
                self.max_momentary = self.max_momentary.max(newest(self.recent.len()));
            }
            self.steps += 1;
            if self.steps == STEPS_IN_TENTH {
                self.steps = 0;
                self.tenths.push(newest(STEPS_IN_TENTH));
            }
            if self.recent.len() == MOMENTARY_TENTHS * STEPS_IN_TENTH {
                self.recent.pop_front();
            }
        }
        filters.sums.drain(..done as usize);
        filters.position += filters.len;
        filters.len = 0;
    }

    pub(super) fn finish(self) -> (Loudness, Powers) {
        let powers = Powers(self.tenths);
        let loudness = Loudness {
            max_momentary: audible_level(self.max_momentary),
            ..of_all(&[&powers])
        };
        (loudness, powers)
    }
}

/// Weights of the channels in the order of the decoder.
fn weights(spec: AudioSpec) -> impl Iterator<Item = f64> {
    let speakers = spec.channels.speakers();
    let has = |speaker| speakers.is_some_and(|speakers| speakers.contains(speaker));
    let has_sides = has(Speakers::SIDE_LEFT) || has(Speakers::SIDE_RIGHT);
    let mut bits = (0..u32::BITS).filter(move |bit| speakers.is_some_and(|speakers| speakers.mask() >> bit & 1 != 0));
    (0..spec.channels.count()).map(move |_| {
        let speaker = bits.next().map(|bit| Speakers::from_mask(1 << bit));
        match speaker {
            Some(Speakers::LOW_FREQUENCY) => 0.0,
            Some(Speakers::SIDE_LEFT | Speakers::SIDE_RIGHT) => SURROUND,
            // Without others at the sides they are the surround channels of 5.1, in 7.1 they stand further back.
            Some(Speakers::BACK_LEFT | Speakers::BACK_RIGHT) if !has_sides => SURROUND,
            _ => 1.0,
        }
    })
}

/// Sum of the squares behind both filters.
fn power(stages: &[Biquad; 2], states: &mut [[f64; 2]; 2], samples: &[f32]) -> f64 {
    let [first, second] = stages;
    let [[p1, p2], [q1, q2]] = states;
    let mut sum = 0.0;
    for &sample in samples {
        let x = f64::from(sample);
        let y = first.b[0] * x + *p1;
        *p1 = first.b[1] * x - first.a[0] * y + *p2;
        *p2 = first.b[2] * x - first.a[1] * y;
        let z = second.b[0] * y + *q1;
        *q1 = second.b[1] * y - second.a[0] * z + *q2;
        *q2 = second.b[2] * y - second.a[1] * z;
        sum += z * z;
    }
    for state in states.as_flattened_mut() {
        if state.abs() < NOTHING {
            *state = 0.0;
        }
    }
    sum
}

fn level(power: f64) -> f64 {
    10.0 * power.log10() + OFFSET
}

fn means(powers: &[f64], count: usize) -> impl Iterator<Item = f64> + Clone {
    powers
        .windows(count)
        .map(move |window| window.iter().sum::<f64>() / count as f64)
}

/// Mean of what is louder than both gates, the second of which follows from the mean of what is louder than the first.
fn gated_mean(powers: impl Iterator<Item = f64> + Clone, relative: f64) -> Option<f64> {
    let gate = level(mean(powers.clone().filter(|&power| level(power) > ABSOLUTE_GATE))?) + relative;
    mean(powers.filter(|&power| level(power) > gate.max(ABSOLUTE_GATE)))
}

fn mean(powers: impl Iterator<Item = f64>) -> Option<f64> {
    let (sum, count) = powers.fold((0.0, 0_u64), |(sum, count), power| (sum + power, count + 1));
    (count > 0).then(|| sum / count as f64)
}

/// The loudness range of EBU Tech 3342 from the sorted powers of all windows of 3 seconds.
fn range(sorted: &[f64]) -> Option<f32> {
    let behind = |gate: f64| sorted.partition_point(|&power| level(power) < gate);
    let audible = sorted.get(behind(ABSOLUTE_GATE)..)?;
    let gate = level(mean(audible.iter().copied())?) + RANGE_GATE;
    let kept = sorted.get(behind(gate.max(ABSOLUTE_GATE))..)?;
    let at = |percent: usize| {
        let place = (kept.len().checked_sub(1)? * percent + 50) / 100;
        kept.get(place).map(|&power| level(power))
    };
    Some((at(RANGE_PERCENT.1)? - at(RANGE_PERCENT.0)?) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_stay_the_same_at_their_own_rate() {
        for filter in FILTERS {
            let same = filter.at_rate(TEXT_RATE);
            let pairs = same.b.iter().zip(&filter.b).chain(same.a.iter().zip(&filter.a));
            for (a, b) in pairs {
                assert!((a - b).abs() < 1e-9, "{a} {b}");
            }
        }
    }

    #[test]
    fn filters_sound_the_same_at_other_rates() {
        let response = |filter: Biquad, rate: f64, frequency: f64| {
            let (sin, cos) = (2.0 * PI * frequency / rate).sin_cos();
            let (sin2, cos2) = (4.0 * PI * frequency / rate).sin_cos();
            let power = |[c0, c1, c2]: [f64; 3]| (c0 + c1 * cos + c2 * cos2).powi(2) + (c1 * sin + c2 * sin2).powi(2);
            10.0 * (power(filter.b) / power([1.0, filter.a[0], filter.a[1]])).log10()
        };
        for filter in FILTERS {
            for rate in [32_000.0, 44_100.0, 96_000.0, 192_000.0] {
                for frequency in [30.0, 100.0, 997.0, 2000.0, 5000.0] {
                    let expected = response(filter, TEXT_RATE, frequency);
                    let found = response(filter.at_rate(rate), rate, frequency);
                    assert!(
                        (expected - found).abs() < 0.05,
                        "{rate} {frequency}: {expected} {found}"
                    );
                }
            }
        }
    }
}
