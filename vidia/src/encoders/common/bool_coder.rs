//! The boolean entropy encoder that VP8 (RFC 6386, section 7) and VP9 (bitstream specification, section 9.2) share; VP9 begins with a marker of its own.

const BYTE_BITS: u32 = 8;
const EVEN: u8 = 128;
/// The three bits that begin the last byte of a VP9 superframe (annex B), where the data of a frame must not end with them.
const SUPERFRAME_MARKER: u8 = 0b110;

/// The code is one long binary fraction, the lower end of an interval that every decision narrows. Its digits are bytes here; one of them can
/// still grow by a carry from those after it, so the last one and the run of largest digits behind it wait until no carry can come.
pub struct BoolEncoder {
    bytes: Vec<u8>,
    waiting: Option<u8>,
    largest_after_waiting: usize,
    /// The end of the fraction: `behind` bits and the eight that are on the scale of `range`, with a carry above them.
    low: u32,
    behind: u32,
    range: u32,
}

impl Default for BoolEncoder {
    fn default() -> Self {
        Self::new()
    }
}

impl BoolEncoder {
    pub const fn new() -> Self {
        Self {
            bytes: Vec::new(),
            waiting: None,
            largest_after_waiting: 0,
            low: 0,
            behind: 0,
            range: 255,
        }
    }

    /// With the marker bit that every part of a VP9 frame begins with.
    pub fn with_marker() -> Self {
        let mut encoder = Self::new();
        encoder.flag(false);
        encoder
    }

    /// Moves the first digit out of `low`.
    fn take_digit(&mut self) {
        let [.., carry, digit] = (self.low >> self.behind).to_be_bytes();
        self.low &= (1 << self.behind) - 1;
        if digit == u8::MAX && carry == 0 {
            self.largest_after_waiting += 1;
            return;
        }
        self.release(carry);
        self.waiting = Some(digit);
    }

    fn release(&mut self, carry: u8) {
        // the fraction stays below one, so there is always a digit that takes the carry
        self.bytes
            .extend(self.waiting.take().map(|digit| digit.wrapping_add(carry)));
        let settled = self.bytes.len() + self.largest_after_waiting;
        self.bytes.resize(settled, u8::MAX.wrapping_add(carry));
        self.largest_after_waiting = 0;
    }

    #[inline]
    pub fn put(&mut self, bit: bool, probability: u8) {
        let split = 1 + (((self.range - 1) * u32::from(probability)) >> BYTE_BITS);
        if bit {
            self.low += split;
            self.range -= split;
        } else {
            self.range = split;
        }
        let shift = self.range.leading_zeros() - (u32::BITS - BYTE_BITS);
        self.range <<= shift;
        self.low <<= shift;
        self.behind += shift;
        if self.behind >= BYTE_BITS {
            self.take_digit();
            self.behind -= BYTE_BITS;
        }
    }

    pub fn flag(&mut self, bit: bool) {
        self.put(bit, EVEN);
    }

    pub fn literal(&mut self, value: u32, bits: u32) {
        for bit in (0..bits).rev() {
            self.flag((value >> bit) & 1 != 0);
        }
    }

    /// Everything up to the last bit of the lower end; a decoder reads zeros after it.
    pub fn finish(mut self) -> Vec<u8> {
        self.take_digit();
        self.low <<= BYTE_BITS - self.behind;
        self.behind = 0;
        self.take_digit();
        self.release(0);
        if self.bytes.last().is_some_and(|byte| byte >> 5 == SUPERFRAME_MARKER) {
            self.bytes.push(0);
        }
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::common::bool_decoder::BoolDecoder;

    /// Decisions with probabilities, some of which make long runs of the largest digit.
    fn decisions(seed: u32, count: usize) -> Vec<(bool, u8)> {
        let mut state = seed;
        (0..count)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
                let probability = ((state >> 8) as u8).max(1);
                let is_unlikely = (state >> 16) % 16 < seed % 17;
                (is_unlikely, probability)
            })
            .collect()
    }

    #[test]
    fn decoder_finds_every_decision() {
        for seed in 0..200 {
            let decisions = decisions(seed, seed as usize * 13);
            let mut encoder = BoolEncoder::new();
            for &(bit, probability) in &decisions {
                encoder.put(bit, probability);
            }
            let bytes = encoder.finish();
            let mut decoder = BoolDecoder::new(&bytes);
            for (index, &(bit, probability)) in decisions.iter().enumerate() {
                assert_eq!(decoder.bool(probability), bit, "seed {seed} decision {index}");
            }
        }
    }

    #[test]
    fn carry_runs_through_the_largest_digits() {
        let mut encoder = BoolEncoder::new();
        encoder.waiting = Some(7);
        encoder.largest_after_waiting = 3;
        encoder.low = 0x1_0500 >> BYTE_BITS << BYTE_BITS;
        encoder.behind = BYTE_BITS;
        encoder.take_digit();
        assert_eq!((encoder.bytes, encoder.waiting), (vec![8, 0, 0, 0], Some(5)));
    }
}
