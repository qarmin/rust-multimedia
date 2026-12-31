//! The arithmetic coder that H.264 and HEVC share, for slices that say next to nothing or end early.

use super::bit_writer::BitWriter;

/// Bits of the range.
const RANGE_BITS: u32 = 9;
const INITIAL_RANGE: u32 = 510;
const LEAST_RANGE: u32 = 256;
/// Of the range, for the bin that ends a slice.
const END: u32 = 2;

/// Damaged data makes sense for a while before something is impossible, so that much in front of a fault is not trusted.
pub(crate) const DOUBTFUL_BITS: usize = 2048;

/// Behind a macroblock or a coding tree block, where the data of a slice can be ended.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Cut {
    /// Bits that were read.
    pub(crate) position: usize,
    /// `codIRange` and `codIOffset` of arithmetic coding.
    pub(crate) arithmetic: Option<(u32, u32)>,
}

impl Cut {
    /// The payload up to here, with the bit that ends it.
    pub(crate) fn ended(&self, payload: &[u8]) -> Option<Vec<u8>> {
        const LAST_BIT: u32 = 7;
        // arithmetic coding has read this bit already
        let end = self.position.checked_sub(self.arithmetic.is_some().into())?;
        let mut bytes = payload.get(..=end / 8)?.to_vec();
        let place = LAST_BIT - end as u32 % 8;
        let last = bytes.last_mut()?;
        let Some((range, offset)) = self.arithmetic else {
            *last = *last >> place >> 1 << place << 1 | 1 << place;
            return Some(bytes);
        };
        *last = *last >> place << place;
        // the largest two offsets end a slice, and all of the range leaves what was decoded before as it is
        let mut added = (range - 2).checked_sub(offset)?;
        added += u32::from(((u32::from(*last) >> place) + added).is_multiple_of(2));
        let mut carry = added << place;
        for byte in bytes.iter_mut().rev() {
            let sum = u32::from(*byte) + (carry & 0xFF);
            *byte = sum as u8;
            carry = (carry >> 8) + (sum >> 8);
        }
        Some(bytes)
    }
}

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
