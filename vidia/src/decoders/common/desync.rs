//! Finding the place from which on a damaged part of entropy coded data is read wrongly.
//!
//! Every data is valid for an arithmetic decoder. Behind a fault its decisions are random, and then they follow the probabilities of the
//! stream exactly, so nothing foretells them better. Those of a picture do so only on average: where the last decisions with the same
//! probability differed from it, the next ones do as well.

use super::{
    bool_decoder::{BoolDecoder, Decisions, EVEN},
    bool_encoder::BoolEncoder,
    erased::erased_part,
};

/// How many more of the last decisions were `true` than their probabilities foretell, and the variance of that.
#[derive(Debug, Clone, Copy, Default)]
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
struct Habits {
    /// See [`Copier::new`].
    strength: f32,
    all: Drift,
    by_probability: [Drift; 256],
}

impl Habits {
    /// The logarithm of how much better a decision was foretold than by its probability.
    #[expect(clippy::indexing_slicing, reason = "there is a place for every byte")]
    fn gain(&mut self, bit: bool, probability: u8) -> f32 {
        let same = &mut self.by_probability[usize::from(probability)];
        let of_false = f32::from(probability) / 256.0;
        let of_true = 1.0 - of_false;
        let bias = self.strength * (self.all.bias(&OF_ALL) + same.bias(&OF_SAME));
        let odds = (of_true / of_false).ln() + bias;
        let foretold = (1.0 / (1.0 + (-odds).exp())).clamp(LEAST_CHANCE, 1.0 - LEAST_CHANCE);
        let variance = of_false * of_true;
        let surplus = if bit { of_false } else { -of_true };
        self.all.add(surplus, variance, &OF_ALL);
        same.add(surplus, variance, &OF_SAME);
        if bit {
            (foretold / of_true).ln()
        } else {
            ((1.0 - foretold) / of_false).ln()
        }
    }
}

/// How many parts at the beginning belong to the picture, by what [`Copier::take_evidence`] tells of each, and how much evidence there is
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

/// Reads decisions, writes them again and keeps count of them.
pub struct Copier<'a> {
    bits: BoolDecoder<'a>,
    /// Where the data ends that can be right.
    end: usize,
    written: BoolEncoder,
    habits: Box<Habits>,
    evidence: f32,
}

impl<'a> Copier<'a> {
    /// So many bytes may be read behind the end. `strength` is one for VP9, whose probabilities are those of the frame, and more where they
    /// fit it less.
    pub fn new(data: &'a [u8], tolerated: usize, strength: f32) -> Self {
        Self {
            bits: BoolDecoder::new(data),
            end: erased_part(data).unwrap_or(data.len() + tolerated),
            written: BoolEncoder::new(),
            habits: Box::new(Habits {
                strength,
                all: Drift::default(),
                by_probability: [Drift::default(); 256],
            }),
            evidence: 0.0,
        }
    }

    pub const fn bits(&self) -> &BoolDecoder<'a> {
        &self.bits
    }

    /// Whether everything that was read can be right.
    pub const fn is_within_data(&self) -> bool {
        self.bits.consumed_bytes() <= self.end
    }

    /// Reads a decision and writes another one.
    pub fn replace(&mut self, probability: u8, bit: bool) {
        self.bits.bool(probability);
        self.written.put(bit, probability);
    }

    /// For what is written in place of decisions that were lost.
    pub const fn written(&mut self) -> &mut BoolEncoder {
        &mut self.written
    }

    /// How much speaks for a picture in what was read since the last call, against it below zero.
    pub fn take_evidence(&mut self) -> f32 {
        std::mem::take(&mut self.evidence)
    }

    pub fn finish(self) -> Vec<u8> {
        self.written.finish()
    }
}

impl Decisions for Copier<'_> {
    fn bool(&mut self, probability: u8) -> bool {
        let bit = self.bits.bool(probability);
        self.written.put(bit, probability);
        // tells nothing about a picture
        if probability != EVEN {
            self.evidence += self.habits.gain(bit, probability);
        }
        bit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PARTS: usize = 200;
    const PER_PART: usize = 40;

    /// They differ as in real streams. With a single one a decoder finds its way back behind a fault.
    const fn probability(index: usize) -> u8 {
        100 + (index * 37 % 101) as u8
    }

    /// Data of a picture that has more detail in some parts than in others, all coded with the mean probabilities.
    fn uneven() -> Vec<u8> {
        let mut state = 7_u32;
        let mut encoder = BoolEncoder::new();
        for part in 0..PARTS {
            for index in part * PER_PART..(part + 1) * PER_PART {
                let mean = probability(index);
                let of_part = if part / 10 % 2 == 0 { mean + 40 } else { mean - 40 };
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
                encoder.put((state >> 16) as u8 >= of_part, mean);
            }
        }
        encoder.finish()
    }

    fn intact(data: &[u8]) -> usize {
        let mut copier = Copier::new(data, 0, 1.0);
        let evidence: Vec<_> = (0..PARTS)
            .map(|part| {
                for index in part * PER_PART..(part + 1) * PER_PART {
                    copier.bool(probability(index));
                }
                copier.take_evidence()
            })
            .collect();
        assert!(copier.bits().consumed_bytes() > data.len() / 2);
        intact_parts(evidence.into_iter()).0
    }

    #[test]
    fn random_decisions_are_told_from_a_picture() {
        let data = uneven();
        assert!(intact(&data) > PARTS * 9 / 10);
        for eighth in [2, 4, 6] {
            let mut damaged = data.clone();
            damaged[data.len() * eighth / 8] ^= 0x40;
            let expected = PARTS * eighth / 8;
            assert!(
                intact(&damaged).abs_diff(expected) < PARTS / 8,
                "{eighth} {}",
                intact(&damaged)
            );
        }
    }

    #[test]
    fn copies_are_read_like_the_original() {
        let data = uneven();
        let mut copier = Copier::new(&data, 0, 1.0);
        let read: Vec<_> = (0..PARTS * PER_PART)
            .map(|index| copier.bool(probability(index)))
            .collect();
        let copy = copier.finish();
        let mut bits = BoolDecoder::new(&copy);
        for (index, bit) in read.into_iter().enumerate() {
            assert_eq!(bits.bool(probability(index)), bit, "{index}");
        }
    }
}
