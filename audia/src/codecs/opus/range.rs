//! The range decoder of RFC 6716, section 4.1.

#![expect(clippy::indexing_slicing, reason = "the steps are numbered by three bits")]

use core::ops::Range;

/// The range is refilled whenever it is not larger.
const SMALLEST_RANGE: u32 = 1 << 23;

/// Bits of a range that its logarithm is taken of.
const PRECISION: u32 = 16;

/// For ranges between eight even steps, from where on the logarithm in eighths is one higher than the number of the step.
const NEXT_EIGHTHS: [u32; 8] = {
    let mut table = [0; 8];
    let mut place = 0;
    while place < 8 {
        let mut rest = (8 + place as u32) << (PRECISION - 4);
        while rest < 1 << PRECISION && eighths(rest) <= place as u32 {
            rest += 1;
        }
        table[place] = rest;
        place += 1;
    }
    table
};

/// The first three digits behind the point of the logarithm to the base 2, as the format defines them.
const fn eighths(mut rest: u32) -> u32 {
    let mut digits = 0;
    let mut step = 0;
    // The logarithm gets one more binary digit with every square.
    while step < 3 {
        rest = (rest * rest) >> (PRECISION - 1);
        let digit = rest >> PRECISION;
        digits = digits << 1 | digit;
        rest >>= digit;
        step += 1;
    }
    digits
}

/// Reads past the end give zeros, as the format wants it.
#[derive(Debug, Clone)]
pub(super) struct RangeDecoder<'a> {
    data: &'a [u8],
    next: usize,
    /// The last byte, whose lowest bit is still to be used.
    byte: u32,
    value: u32,
    range: u32,
    /// Bits read so far, with those that wait in `range`.
    bits: u32,
    /// Bytes at the end that were read as plain bits.
    taken: usize,
    /// Plain bits that wait, the next one is the lowest.
    plain: u64,
    plain_bits: u32,
}

impl<'a> RangeDecoder<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        let first = data.first().map_or(0, |&byte| u32::from(byte));
        let mut decoder = Self {
            data,
            next: 1,
            byte: first,
            value: 127 - (first >> 1),
            range: 128,
            bits: 9,
            taken: 0,
            plain: 0,
            plain_bits: 0,
        };
        decoder.refill();
        decoder
    }

    fn refill(&mut self) {
        while self.range <= SMALLEST_RANGE {
            let byte = self.data.get(self.next).map_or(0, |&byte| u32::from(byte));
            self.next += 1;
            let bits = (self.byte << 8 | byte) >> 1 & 0xff;
            self.byte = byte;
            self.value = ((self.value << 8) + (255 - bits)) & 0x7fff_ffff;
            self.range <<= 8;
            self.bits += 8;
        }
    }

    /// Reads a symbol whose frequencies, out of 256, are given.
    #[inline]
    pub(super) fn symbol(&mut self, frequencies: &[u8]) -> usize {
        self.symbol_of::<8>(frequencies)
    }

    /// Reads a symbol whose frequencies add up to `1 << TOTAL_BITS`.
    #[inline]
    pub(super) fn symbol_of<const TOTAL_BITS: u32>(&mut self, frequencies: &[u8]) -> usize {
        let part = self.range >> TOTAL_BITS;
        let mut above = 1 << TOTAL_BITS;
        let mut end = self.range;
        // What the division leaves over belongs to the first symbol that exists.
        let existing = frequencies.iter().enumerate().filter(|&(_, &frequency)| frequency > 0);
        for (symbol, &frequency) in existing {
            above -= u32::from(frequency);
            let start = part * above;
            if self.value >= start {
                self.value -= start;
                self.range = end - start;
                self.refill();
                return symbol;
            }
            end = start;
        }
        // The frequencies of every table add up to the total, which a test makes sure of.
        0
    }

    /// Reads a value out of `total` parts. `find` gets one of the parts and returns the value it belongs to, with all parts of that value.
    #[inline]
    pub(super) fn choose<T>(&mut self, total: u32, find: impl FnOnce(u32) -> (T, Range<u32>)) -> T {
        let part = self.range / total;
        let place = total - (self.value / part + 1).min(total);
        let (value, Range { start, end }) = find(place);
        let above = part * (total - end);
        self.value -= above;
        self.range = if start > 0 {
            part * (end - start)
        } else {
            self.range - above
        };
        self.refill();
        value
    }

    /// Reads a number below `total`, all of which are as frequent.
    pub(super) fn number(&mut self, total: u32) -> u32 {
        const CODED_BITS: u32 = 8;
        let Some(last) = total.checked_sub(1).filter(|&last| last > 0) else {
            return 0;
        };
        let even = |place| (place, place..place + 1);
        let plain_bits = (u32::BITS - last.leading_zeros()).saturating_sub(CODED_BITS);
        if plain_bits == 0 {
            return self.choose(total, even);
        }
        let high = self.choose((last >> plain_bits) + 1, even);
        (high << plain_bits | self.plain(plain_bits)).min(last)
    }

    /// Reads a bit that is 1 in one of `1 << rarity` cases.
    pub(super) fn rare_bit(&mut self, rarity: u32) -> bool {
        let part = self.range >> rarity;
        let bit = self.value < part;
        if bit {
            self.range = part;
        } else {
            self.value -= part;
            self.range -= part;
        }
        self.refill();
        bit
    }

    /// Reads up to 24 bits that are not coded and stand at the end, the last byte first.
    pub(super) fn plain(&mut self, bits: u32) -> u32 {
        while self.plain_bits < bits {
            self.taken += 1;
            let place = self.data.len().checked_sub(self.taken);
            let byte = place.and_then(|place| self.data.get(place)).copied().unwrap_or(0);
            self.plain |= u64::from(byte) << self.plain_bits;
            self.plain_bits += u8::BITS;
        }
        let value = self.plain & ((1 << bits) - 1);
        self.plain >>= bits;
        self.plain_bits -= bits;
        self.bits += bits;
        value as u32
    }

    /// Reads a bit that is as often 0 as 1.
    pub(super) fn even_bit(&mut self) -> bool {
        self.rare_bit(1)
    }

    /// Bits used so far, rounded up.
    pub(super) const fn used_bits(&self) -> u32 {
        self.bits - (u32::BITS - self.range.leading_zeros())
    }

    /// Bits used so far in eighths of a bit, rounded up.
    pub(super) const fn used_eighths(&self) -> u32 {
        let whole = u32::BITS - self.range.leading_zeros();
        let rest = self.range >> (whole - PRECISION);
        // The upper bits tell the eighth nearly, which is the same one or the next one.
        let place = (rest >> (PRECISION - 4)) & 7;
        let eighth = place + (rest >= NEXT_EIGHTHS[place as usize]) as u32;
        (self.bits << 3) - (whole << 3) - eighth
    }

    /// All bits, used or not.
    pub(super) const fn all_bits(&self) -> u32 {
        self.data.len() as u32 * u8::BITS
    }

    /// Takes bytes away from the end that belong to something else.
    pub(super) fn split_off(&mut self, len: usize) -> &'a [u8] {
        let (kept, end) = self.data.split_at(self.data.len().saturating_sub(len));
        self.data = kept;
        end
    }

    /// An encoder has the same number after the same symbols.
    pub(super) const fn state(&self) -> u32 {
        self.range
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_of_eighths_is_right() {
        for rest in 1 << (PRECISION - 1)..1 << PRECISION {
            let mut decoder = RangeDecoder::new(&[]);
            (decoder.range, decoder.bits) = (rest, 100);
            assert_eq!(decoder.used_eighths(), (100 << 3) - (PRECISION << 3 | eighths(rest)));
        }
    }
}
