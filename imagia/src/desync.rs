//! Finding the place from which on a damaged part of arithmetic coded data is read wrongly; for the decoders of this crate and those of `vidia`, no API for others.
//!
//! Every data is valid for an arithmetic decoder. Behind a fault its decisions are random, and then they follow the probabilities of the
//! stream exactly, so nothing foretells them better. Those of a picture do so only on average: where the last decisions with the same
//! probability differed from it, the next ones do as well.

use crate::prelude::*;

/// How many more of the last decisions were `true` than their probabilities foretell, and the variance of that.
#[derive(Debug, Clone, Copy)]
struct Drift {
    surplus: f32,
    variance: f32,
}

/// How a [`Drift`] forgets and what it tells about the next decision.
struct Memory {
    /// Variance of the decisions that count.
    length: f32,
    /// Variance that stands against the first ones.
    inertia: f32,
    weight: f32,
}

/// Fitted to films of VP9, each with the weights that the others give.
const OF_ALL: Memory = Memory {
    length: 16.0,
    inertia: 4.0,
    weight: 0.6,
};
const OF_SAME: Memory = Memory {
    length: 8.0,
    inertia: 2.0,
    weight: 0.63,
};
/// The evidence that the last parts in front of a fault need, as noise looks worse than a part that is lost.
const CAUTION: f32 = 1.0;
/// Decisions are never more certain than this.
const LEAST_CHANCE: f32 = 1e-4;

impl Drift {
    fn add(&mut self, surplus: f32, variance: f32, memory: &Memory) {
        let kept = 1.0 - variance / memory.length;
        self.surplus = self.surplus * kept + surplus;
        self.variance = self.variance * kept + variance;
    }

    /// What is added to the logarithm of the odds.
    fn bias(self, memory: &Memory) -> f32 {
        memory.weight * self.surplus / (self.variance + memory.inertia)
    }
}

/// Foretells decisions from those before them.
#[derive(Debug, Clone, Copy)]
pub struct Habits {
    strength: f32,
    all: Drift,
    by_probability: [Drift; 256],
}

impl Habits {
    /// `strength` is one for VP9, whose probabilities are those of the frame, and more where they fit it less.
    pub const fn new(strength: f32) -> Self {
        const NONE: Drift = Drift {
            surplus: 0.0,
            variance: 0.0,
        };
        Self {
            strength,
            all: NONE,
            by_probability: [NONE; 256],
        }
    }

    /// The logarithm of how much better a decision was foretold than by chance, which gives `false` in `split` of `range` cases: near to the
    /// probability, but up to twice as often when that is small. For random data the exponential of a sum of gains is 1 on average.
    pub fn gain(&mut self, bit: bool, probability: u8, split: u32, range: u32) -> f32 {
        let same = &mut self.by_probability[usize::from(probability)];
        // zero, which libwebp writes, leaves `false` a chance as well
        let of_false = f32::from(probability.max(1)) / 256.0;
        let of_true = 1.0 - of_false;
        let bias = self.strength * (self.all.bias(&OF_ALL) + same.bias(&OF_SAME));
        let odds = (of_true / of_false).ln() + bias;
        let foretold = (1.0 / (1.0 + (-odds).exp())).clamp(LEAST_CHANCE, 1.0 - LEAST_CHANCE);
        let variance = of_false * of_true;
        let surplus = if bit { of_false } else { -of_true };
        self.all.add(surplus, variance, &OF_ALL);
        same.add(surplus, variance, &OF_SAME);
        let (cases, foretold) = if bit {
            (range - split, foretold)
        } else {
            (split, 1.0 - foretold)
        };
        (foretold * range as f32 / cases as f32).ln()
    }
}

/// How many parts at the beginning belong to the picture, by the sum of the gains of each, and how much evidence there is
/// against the others.
pub fn intact_parts(evidence: impl Iterator<Item = f32>) -> (usize, f32) {
    let sums: Vec<f32> = evidence
        .scan(0.0, |sum, evidence| {
            *sum += evidence;
            Some(*sum)
        })
        .collect();
    let best = sums.iter().copied().fold(0.0, f32::max);
    let last = sums.last().copied().unwrap_or(0.0);
    let count = if last >= best {
        sums.len()
    } else if best <= CAUTION {
        0
    } else {
        sums.iter().take_while(|&&sum| sum < best - CAUTION).count() + 1
    };
    (count, best - last)
}

/// Healthy streams of nearly empty pictures have runs of up to about 180 zeros.
const ERASED_BYTES: usize = 256;

/// Looks for zeros where a disk or a copy lost a sector and returns where they begin; zeros at the end are padding.
pub fn erased_part(data: &[u8]) -> Option<usize> {
    let end = data.iter().rposition(|&byte| byte != 0).unwrap_or(0);
    let mut run = 0;
    let last = data.iter().take(end).position(|&byte| {
        run = if byte == 0 { run + 1 } else { 0 };
        run >= ERASED_BYTES
    })?;
    Some(last + 1 - ERASED_BYTES)
}
