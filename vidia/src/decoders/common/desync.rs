//! Copies arithmetic coded data and tells how far it is read rightly, see [`imagia::desync`].

use imagia::desync::{Habits, overwritten_part};

use super::{
    bool_decoder::{BoolDecoder, Decisions, EVEN},
    bool_encoder::BoolEncoder,
};

/// The chances are taken from the probabilities, as the exact ones of the decoder find the places of faults slightly worse.
const PROBABILITY_RANGE: u32 = 256;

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
    /// So many bytes may be read behind the end. See [`Habits::new`] for `strength`.
    pub fn new(data: &'a [u8], tolerated: usize, strength: f32) -> Self {
        Self {
            bits: BoolDecoder::new(data),
            end: overwritten_part(data).unwrap_or(data.len() + tolerated),
            written: BoolEncoder::new(),
            habits: Box::new(Habits::new(strength)),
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
            self.evidence += self
                .habits
                .gain(bit, probability, u32::from(probability.max(1)), PROBABILITY_RANGE);
        }
        bit
    }
}

#[cfg(test)]
mod tests {
    use imagia::desync::intact_parts;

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
