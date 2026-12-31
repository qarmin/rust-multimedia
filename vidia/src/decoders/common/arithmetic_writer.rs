//! The arithmetic coder that H.264 and HEVC share, for slices that say next to nothing.

use super::bit_writer::BitWriter;

/// Bits of the range.
const RANGE_BITS: u32 = 9;
const INITIAL_RANGE: u32 = 510;
const LEAST_RANGE: u32 = 256;
/// Of the range, for the bin that ends a slice.
const END: u32 = 2;

/// Clause 9.3.4 of H.264, clause 9.3.4 of HEVC.
pub(crate) struct ArithmeticWriter<'a> {
    bits: &'a mut BitWriter,
    low: u32,
    range: u32,
    /// Bits whose value the next one decides.
    outstanding: u32,
    is_first: bool,
}

impl<'a> ArithmeticWriter<'a> {
    pub(crate) const fn new(bits: &'a mut BitWriter) -> Self {
        Self {
            bits,
            low: 0,
            range: INITIAL_RANGE,
            outstanding: 0,
            is_first: true,
        }
    }

    /// `ranges` are those of the less probable value by the two bits behind the highest one of the range.
    pub(crate) fn decide(&mut self, ranges: [u8; 4], is_least: bool) {
        let [a, b, c, d] = ranges;
        let least = u32::from(match self.range >> 6 & 3 {
            0 => a,
            1 => b,
            2 => c,
            _ => d,
        });
        self.range -= least;
        if is_least {
            self.low += self.range;
            self.range = least;
        }
        self.renormalise();
    }

    /// The last bin of a slice or of a part also writes the bit that ends its data.
    pub(crate) fn terminate(&mut self, is_end: bool) {
        self.range -= END;
        if !is_end {
            self.renormalise();
            return;
        }
        self.low += self.range;
        self.range = END;
        self.renormalise();
        self.put(self.low >> RANGE_BITS & 1 != 0);
        self.bits.u(2, self.low >> (RANGE_BITS - 2) & 3 | 1);
    }

    fn renormalise(&mut self) {
        const HALF: u32 = 1 << RANGE_BITS;
        const QUARTER: u32 = HALF / 2;
        while self.range < LEAST_RANGE {
            if self.low < QUARTER {
                self.put(false);
            } else if self.low >= HALF {
                self.low -= HALF;
                self.put(true);
            } else {
                self.low -= QUARTER;
                self.outstanding += 1;
            }
            self.range *= 2;
            self.low *= 2;
        }
    }

    fn put(&mut self, bit: bool) {
        if self.is_first {
            self.is_first = false;
        } else {
            self.bits.u(1, bit.into());
        }
        for _ in 0..std::mem::take(&mut self.outstanding) {
            self.bits.u(1, (!bit).into());
        }
    }
}
