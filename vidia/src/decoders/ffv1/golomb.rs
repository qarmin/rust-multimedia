//! Golomb Rice codes with run lengths, RFC 9043, section 3.8.2.

use crate::decoders::common::bit_reader::BitReader;

const ESCAPE_PREFIX: u32 = 12;
const ESCAPE_OFFSET: u32 = 11;
const MAX_COUNT: i32 = 128;
const RUN_BITS: [u8; 41] = [
    0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
    19, 20, 21, 22, 23, 24,
];

/// What a context has learned.
#[derive(Clone, Copy, Debug)]
pub(super) struct Statistics {
    drift: i32,
    error_sum: i32,
    bias: i32,
    count: i32,
}

impl Default for Statistics {
    fn default() -> Self {
        Self {
            drift: 0,
            error_sum: 4,
            bias: 0,
            count: 1,
        }
    }
}

#[inline(always)]
const fn sign_extend(value: i32, bits: u32) -> i32 {
    value << (32 - bits) >> (32 - bits)
}

#[inline(always)]
fn read_signed(reader: &mut BitReader<'_>, suffix_bits: u32, escape_bits: u32) -> i32 {
    let window = reader.window();
    let prefix = window.leading_zeros();
    let value = if prefix < ESCAPE_PREFIX {
        let length = prefix + 1 + suffix_bits;
        reader.skip(length);
        // the bit that ends the prefix is a part of the number
        (window >> (u64::BITS - length)) as u32 + (prefix << suffix_bits) - (1 << suffix_bits)
    } else {
        reader.skip(ESCAPE_PREFIX);
        reader.read(escape_bits) + ESCAPE_OFFSET
    };
    (value >> 1) as i32 ^ -((value & 1) as i32)
}

impl Statistics {
    /// Reads a difference of `bits` bits.
    #[inline(always)]
    fn read(&mut self, reader: &mut BitReader<'_>, bits: u32) -> i32 {
        // the least shift that brings the count up to the sum
        let mut suffix_bits = self
            .count
            .leading_zeros()
            .saturating_sub(self.error_sum.leading_zeros());
        suffix_bits += u32::from(self.count << suffix_bits < self.error_sum);
        let mut value = read_signed(reader, suffix_bits, bits);
        value ^= -i32::from(2 * self.drift < -self.count);
        let difference = sign_extend(value + self.bias, bits);
        self.error_sum += value.abs();
        self.drift += value;
        if self.count == MAX_COUNT {
            self.count >>= 1;
            self.drift >>= 1;
            self.error_sum >>= 1;
        }
        self.count += 1;
        if self.drift <= -self.count {
            self.bias = (self.bias - 1).max(-128);
            self.drift = (self.drift + self.count).max(1 - self.count);
        } else if self.drift > 0 {
            self.bias = (self.bias + 1).min(127);
            self.drift = (self.drift - self.count).min(0);
        }
        difference
    }
}

/// Position in a run of exactly predicted samples.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Run {
    #[default]
    None,
    /// More may follow after this many samples.
    Open(usize),
    /// A sample that differs follows after this many.
    Last(usize),
}

pub(super) struct GolombCoder<'a> {
    pub(super) reader: BitReader<'a>,
    /// Bits of a difference.
    pub(super) bits: u32,
    run: Run,
    run_index: usize,
}

impl<'a> GolombCoder<'a> {
    pub(super) const fn new(data: &'a [u8], bits: u32) -> Self {
        Self {
            reader: BitReader::new(data),
            bits,
            run: Run::None,
            run_index: 0,
        }
    }

    pub(super) const fn start_plane(&mut self) {
        self.run_index = 0;
    }

    pub(super) const fn start_row(&mut self) {
        self.run = Run::None;
    }

    /// Next difference; `samples_left` counts this one and the rest of the row.
    #[inline(always)]
    pub(super) fn difference(&mut self, is_flat: bool, samples_left: usize, statistics: &mut Statistics) -> i32 {
        if is_flat && self.run == Run::None {
            self.run = Run::Open(0);
        }
        let is_run = self.run != Run::None;
        if is_run {
            if self.run == Run::Open(0) {
                self.run = self.read_run(samples_left);
            }
            if let Run::Open(count) | Run::Last(count) = &mut self.run
                && *count > 0
            {
                *count -= 1;
                return 0;
            }
            self.run = Run::None;
        }
        let difference = statistics.read(&mut self.reader, self.bits);
        difference + i32::from(is_run && difference >= 0)
    }

    fn read_run(&mut self, samples_left: usize) -> Run {
        let bits = u32::from(RUN_BITS[self.run_index]);
        if self.reader.flag() {
            let count = 1 << bits;
            if count <= samples_left {
                self.run_index = (self.run_index + 1).min(RUN_BITS.len() - 1);
            }
            Run::Open(count)
        } else {
            self.run_index = self.run_index.saturating_sub(1);
            Run::Last(self.reader.read(bits) as usize)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 9043, table 3, whose values are those before the sign is taken out.
    #[test]
    fn codes_of_the_specification() {
        for (suffix_bits, data, value) in [
            (0, [0b1000_0000, 0, 0], 0),
            (0, [0b0010_0000, 0, 0], 1),
            (2, [0b1000_0000, 0, 0], 0),
            (2, [0b1100_0000, 0, 0], 1),
            (2, [0b0101_0000, 0, 0], -3),
            (5, [0, 0b0000_1000, 0], -70),
        ] {
            assert_eq!(
                read_signed(&mut BitReader::new(&data), suffix_bits, 8),
                value,
                "{data:?}"
            );
        }
    }

    #[test]
    fn runs_end_with_a_sample_that_differs() {
        // four runs of one sample, one of two, one more sample and a difference
        let data = [0b1111_1010, 0b1100_0000];
        let mut coder = GolombCoder::new(&data, 8);
        coder.start_row();
        let mut statistics = Statistics::default();
        let row: Vec<_> = (0..8).map(|x| coder.difference(true, 8 - x, &mut statistics)).collect();
        assert_eq!(row[..7], [0; 7]);
        assert_ne!(row[7], 0);
        assert_eq!(coder.run, Run::None);
    }
}
