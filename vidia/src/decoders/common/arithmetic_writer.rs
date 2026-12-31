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

/// Goes on with the data of a slice where it was cut, so that the same slice has other blocks from there on.
#[cfg(feature = "hevc")]
pub(crate) struct Continuation {
    /// The lower end of the range, whose lowest bit is the last one before `position`.
    bytes: Vec<u8>,
    position: usize,
    range: u32,
}

#[cfg(feature = "hevc")]
impl Continuation {
    /// Behind nothing.
    pub(crate) fn new() -> Self {
        Self {
            bytes: vec![0; RANGE_BITS.div_ceil(u8::BITS) as usize],
            position: RANGE_BITS as usize,
            range: INITIAL_RANGE,
        }
    }

    pub(crate) fn behind(cut: &Cut, payload: &[u8]) -> Option<Self> {
        let (range, offset) = cut.arithmetic?;
        let mut bytes = payload.get(..cut.position.div_ceil(8))?.to_vec();
        let place = Self::place(cut.position);
        let last = bytes.last_mut()?;
        *last = *last >> place << place;
        // what was read is the lower end and the offset from it
        let mut borrow = offset << place;
        for byte in bytes.iter_mut().rev() {
            let (rest, is_below) = byte.overflowing_sub(borrow as u8);
            *byte = rest;
            borrow = (borrow >> 8) + u32::from(is_below);
        }
        (borrow == 0).then_some(Self {
            bytes,
            position: cut.position,
            range,
        })
    }

    /// Of the last bit in its byte, from the right.
    const fn place(position: usize) -> u32 {
        (position.wrapping_neg() % 8) as u32
    }

    fn raise(&mut self, by: u32) {
        let mut carry = by << Self::place(self.position);
        for byte in self.bytes.iter_mut().rev() {
            if carry == 0 {
                break;
            }
            let sum = u32::from(*byte) + (carry & 0xFF);
            *byte = sum as u8;
            carry = (carry >> 8) + (sum >> 8);
        }
    }

    fn lengthen(&mut self) {
        self.position += 1;
        if self.bytes.len() * 8 < self.position {
            self.bytes.push(0);
        }
    }

    fn renormalise(&mut self) {
        while self.range < LEAST_RANGE {
            self.range *= 2;
            self.lengthen();
        }
    }

    /// See [`ArithmeticWriter::decide`].
    pub(crate) fn decide(&mut self, ranges: [u8; 4], is_least: bool) {
        let least = least(ranges, self.range);
        self.range -= least;
        if is_least {
            self.raise(self.range);
            self.range = least;
        }
        self.renormalise();
    }

    /// A bin of equal probabilities.
    pub(crate) fn bypass(&mut self, bin: bool) {
        self.lengthen();
        if bin {
            self.raise(self.range);
        }
    }

    /// A bin that says that nothing ends here.
    pub(crate) fn go_on(&mut self) {
        self.range -= END;
        self.renormalise();
    }

    /// The bin that ends a slice or a part, with the bit that ends its data.
    pub(crate) fn end(mut self) -> Vec<u8> {
        self.raise(self.range - END);
        if let Some(last) = self.bytes.last_mut() {
            *last |= 1 << Self::place(self.position);
        }
        self.bytes
    }
}

/// Part of the range for the less probable value.
fn least([a, b, c, d]: [u8; 4], range: u32) -> u32 {
    u32::from(match range >> 6 & 3 {
        0 => a,
        1 => b,
        2 => c,
        _ => d,
    })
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
        let least = least(ranges, self.range);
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

#[cfg(all(test, feature = "hevc"))]
mod tests {
    use super::*;

    #[test]
    fn a_continuation_of_nothing_writes_the_same() {
        const RANGES: [[u8; 4]; 2] = [[128, 167, 197, 227], [6, 8, 9, 11]];
        for count in 0..200_usize {
            let mut bits = BitWriter::default();
            let mut writer = ArithmeticWriter::new(&mut bits);
            let mut continuation = Continuation::new();
            for bin in 0..count {
                let (ranges, is_least) = (RANGES[bin % 5 / 4], bin * bin % 7 < 3);
                writer.decide(ranges, is_least);
                continuation.decide(ranges, is_least);
                if bin % 11 == 10 {
                    writer.terminate(false);
                    continuation.go_on();
                }
            }
            writer.terminate(true);
            assert_eq!(continuation.end(), bits.take(), "{count}");
        }
    }
}
