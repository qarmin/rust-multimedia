//! Finding the place from which on a damaged part of entropy coded data is read wrongly.
//!
//! Every data is valid for an arithmetic decoder. Behind a fault its decisions are random, and then they follow the probabilities of the
//! stream exactly. Those of a real picture do so only on average: one place has far more detail than its probabilities foretell, another
//! less. So a part that fits its probabilities too well is not a part of the picture.

use super::{
    bool_decoder::{BoolDecoder, Decisions, EVEN},
    bool_encoder::BoolEncoder,
    erased::erased_part,
};

/// How many more decisions were `true` than their probabilities foretell, and the variance of that.
#[derive(Debug, Clone, Copy, Default)]
pub struct Tally {
    surplus: f32,
    variance: f32,
}

impl Tally {
    fn add(&mut self, bit: bool, probability: u8) {
        let of_false = f32::from(probability) / 256.0;
        self.surplus += of_false - if bit { 0.0 } else { 1.0 };
        self.variance += of_false * (1.0 - of_false);
    }
}

/// How pictures deviate from their probabilities.
pub struct Habit {
    /// Variance of the decisions that are looked at together.
    pub window: f32,
    /// How many times larger than that of random decisions their variance is, less one.
    pub spread: f32,
}

/// For each of the parts the logarithm of how much better chance explains it than a picture does.
pub fn evidence(parts: &[Tally], habit: &Habit) -> Vec<f32> {
    let &Habit { window, spread } = habit;
    let constant = spread.ln_1p() / 2.0;
    let mut result = vec![0.0; parts.len()];
    let mut start = 0;
    let mut sum = Tally::default();
    for (index, part) in parts.iter().enumerate() {
        sum.surplus += part.surplus;
        sum.variance += part.variance;
        if sum.variance < window {
            continue;
        }
        let deviation = sum.surplus * sum.surplus / sum.variance;
        let of_window = constant - deviation / 2.0 * spread / (1.0 + spread);
        let members = result.iter_mut().zip(parts).take(index + 1).skip(start);
        for (evidence, part) in members {
            *evidence = of_window * part.variance / sum.variance;
        }
        start = index + 1;
        sum = Tally::default();
    }
    result
}

/// How many parts at the beginning belong to the picture, by [`evidence`], and how much of it there is against the others.
pub fn intact_parts(evidence: impl Iterator<Item = f32>) -> (usize, f32) {
    let (mut sum, mut best, mut count) = (0.0, 0.0, 0);
    for (index, evidence) in evidence.enumerate() {
        sum -= evidence;
        if sum > best {
            (best, count) = (sum, index + 1);
        }
    }
    (count, best - sum)
}

/// Reads decisions, writes them again and keeps count of them.
pub struct Copier<'a> {
    bits: BoolDecoder<'a>,
    /// Where the data ends that can be right.
    end: usize,
    written: BoolEncoder,
    tally: Tally,
}

impl<'a> Copier<'a> {
    /// So many bytes may be read behind the end.
    pub fn new(data: &'a [u8], tolerated: usize) -> Self {
        Self {
            bits: BoolDecoder::new(data),
            end: erased_part(data).unwrap_or(data.len() + tolerated),
            written: BoolEncoder::new(),
            tally: Tally::default(),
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

    /// What was read since the last call.
    pub fn take_tally(&mut self) -> Tally {
        std::mem::take(&mut self.tally)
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
            self.tally.add(bit, probability);
        }
        bit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HABIT: Habit = Habit {
        window: 16.0,
        spread: 4.0,
    };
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
        let mut copier = Copier::new(data, 0);
        let parts: Vec<_> = (0..PARTS)
            .map(|part| {
                for index in part * PER_PART..(part + 1) * PER_PART {
                    copier.bool(probability(index));
                }
                copier.take_tally()
            })
            .collect();
        assert!(copier.bits().consumed_bytes() > data.len() / 2);
        intact_parts(evidence(&parts, &HABIT).into_iter()).0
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
        let mut copier = Copier::new(&data, 0);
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
