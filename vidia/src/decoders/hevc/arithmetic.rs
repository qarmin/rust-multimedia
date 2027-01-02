//! Arithmetic decoder, ITU-T H.265 clause 9.3.

use std::{borrow::BorrowMut, ops::Range};

use crate::decoders::{
    common::arithmetic_writer::Cut,
    hevc::{
        context_tables::{AFTER_LEAST_PROBABLE, AFTER_MOST_PROBABLE, CONTEXTS, INITIAL_VALUES, LEAST_PROBABLE_RANGES},
        fault::{Fault, Outcome},
        screen_content::Color,
    },
};

const SURPLUS_BYTES: usize = 1;

/// States of all contexts, each `pStateIdx << 1 | valMps`.
#[derive(Clone)]
pub struct Contexts {
    states: [u8; STATE_PLACES],
    /// `StatCoeff`, clause 9.3.4.2.
    pub rice: [u8; 4],
    /// Colors that the next palette may take over, `PredictorPaletteEntries`. They are kept and brought back together
    /// with the contexts.
    pub colors: Vec<Color>,
}

impl Contexts {
    /// Clause 9.3.2.2
    pub fn new(kind: usize, qp: i32) -> Self {
        let qp = qp.clamp(0, 51);
        let state = |value: u8| {
            let slope = i32::from(value >> 4) * 5 - 45;
            let offset = (i32::from(value & 15) << 3) - 16;
            let state = (((slope * qp) >> 4) + offset).clamp(1, 126);
            if state > 63 {
                ((state - 64) << 1 | 1) as u8
            } else {
                ((63 - state) << 1) as u8
            }
        };
        let mut states = [0; STATE_PLACES];
        for (to, &value) in states.iter_mut().zip(&INITIAL_VALUES[kind]) {
            *to = state(value);
        }
        Self {
            states,
            rice: [0; 4],
            colors: Vec::new(),
        }
    }

    /// What [`ArithmeticWriter::decide`](crate::decoders::common::arithmetic_writer::ArithmeticWriter::decide) needs for a bin.
    pub fn code(&mut self, context: usize, bin: bool) -> ([u8; 4], bool) {
        let state = usize::from(self.states[context]);
        let is_least = bin != (state & 1 != 0);
        self.states[context] = next_state(STEPS[state], is_least);
        (LEAST_PROBABLE_RANGES[state >> 1], is_least)
    }
}

/// More than there are contexts, so that no place in this power of two has to be checked.
const STATE_PLACES: usize = 256;
const _: () = assert!(CONTEXTS <= STATE_PLACES);
const STATES: usize = 128;

/// Where the state behind a most probable value begins in a number of [`STEPS`], that behind a least probable one is in the
/// byte above it.
const NEXT_SHIFT: u32 = 32;

/// All that a bin needs to know of its state, so that it is loaded only once: in the four lowest bytes the ranges of the
/// least probable value, by the two bits of the range behind its highest one, and then the states that follow.
static STEPS: [u64; STATES] = {
    let mut steps = [0; STATES];
    let mut state = 0;
    while state < STATES {
        let (probability, most) = (state >> 1, state as u8 & 1);
        let flips = probability == 0;
        let after_most = AFTER_MOST_PROBABLE[probability] << 1 | most;
        let after_least = AFTER_LEAST_PROBABLE[probability] << 1 | (most ^ flips as u8);
        let ranges = u32::from_le_bytes(LEAST_PROBABLE_RANGES[probability]);
        steps[state] = (after_least as u64) << (NEXT_SHIFT + 8) | (after_most as u64) << NEXT_SHIFT | ranges as u64;
        state += 1;
    }
    steps
};

#[inline(always)]
const fn next_state(step: u64, is_least: bool) -> u8 {
    (step >> (NEXT_SHIFT + 8 * is_least as u32)) as u8
}

/// Bits of `ivlOffset` and `ivlCurrRange`.
const RANGE_BITS: u32 = 9;
/// Of the offset inside the window.
const RANGE_SHIFT: u32 = u64::BITS - RANGE_BITS;
const FIRST_RANGE: u32 = 510;
const LOW_RANGE: u32 = 256;

pub struct ArithmeticDecoder<'a, C = Contexts> {
    data: &'a [u8],
    /// Where the next bytes for the window come from. Counts on behind the end, where zeros are read.
    next: usize,
    /// The offset in the highest bits, unread bits below it.
    window: u64,
    /// Bits of the window that are filled.
    filled: u32,
    range: u32,
    pub contexts: C,
}

impl<'a> ArithmeticDecoder<'a> {
    pub fn new(data: &'a [u8], start: usize, contexts: Contexts) -> Outcome<Self> {
        let mut decoder = Self {
            data,
            next: start,
            window: 0,
            filled: 0,
            range: FIRST_RANGE,
            contexts,
        };
        decoder.start(start)?;
        Ok(decoder)
    }

    /// A copy without the contexts. While a function works on it alone, its numbers can stay in registers.
    #[inline(always)]
    pub const fn detached(&mut self) -> ArithmeticDecoder<'a, &mut Contexts> {
        ArithmeticDecoder {
            data: self.data,
            next: self.next,
            window: self.window,
            filled: self.filled,
            range: self.range,
            contexts: &mut self.contexts,
        }
    }

    /// Goes on where a copy is now.
    #[inline(always)]
    pub const fn go_on(&mut self, (next, window, filled, range): Progress) {
        self.next = next;
        self.window = window;
        self.filled = filled;
        self.range = range;
    }
}

/// What reading changes besides the contexts.
type Progress = (usize, u64, u32, u32);

impl<'a, C: BorrowMut<Contexts>> ArithmeticDecoder<'a, C> {
    #[inline(always)]
    pub const fn progress(&self) -> Progress {
        (self.next, self.window, self.filled, self.range)
    }

    /// Clause 9.3.2.6
    pub fn start(&mut self, position: usize) -> Outcome<()> {
        self.next = position;
        self.window = 0;
        self.filled = 0;
        self.range = FIRST_RANGE;
        self.fill();
        if self.window >> RANGE_SHIFT >= u64::from(FIRST_RANGE) {
            return Err(Fault::Invalid("start of HEVC slice data"));
        }
        self.check()
    }

    /// Whether more was read than there is.
    #[inline]
    pub fn check(&self) -> Outcome<()> {
        if self.position() > self.data.len() * 8 {
            Err(Fault::Truncated)
        } else {
            Ok(())
        }
    }

    /// Bits read so far, as counted by the specification.
    #[inline]
    const fn position(&self) -> usize {
        self.next * 8 + RANGE_BITS as usize - self.filled as usize
    }

    /// In front of [`Self::terminate`].
    pub const fn cut(&self) -> Cut {
        Cut {
            position: self.position(),
            arithmetic: Some((self.range, (self.window >> RANGE_SHIFT) as u32)),
        }
    }

    #[inline(always)]
    fn fill(&mut self) {
        // may bring some bits of one more byte, the next time puts the same ones there
        let word = match self.data.get(self.next..).and_then(|rest| rest.first_chunk::<8>()) {
            Some(&bytes) => u64::from_be_bytes(bytes),
            None => last_word(self.data, self.next),
        };
        self.window |= word >> self.filled;
        let bytes = (u64::BITS - 1 - self.filled) / 8;
        self.next += bytes as usize;
        self.filled += bytes * 8;
    }

    /// Makes sure that this many bits can be read behind those of the offset.
    #[inline(always)]
    fn reserve(&mut self, bits: u32) {
        if self.filled < RANGE_BITS + bits {
            self.fill();
        }
    }

    /// A bin with a context of its own.
    #[inline(always)]
    pub fn bin(&mut self, context: usize) -> bool {
        const LONGEST_SHIFT: u32 = 8;
        self.reserve(LONGEST_SHIFT);
        let state = &mut self.contexts.borrow_mut().states[context % STATE_PLACES];
        let most_probable = *state & 1 != 0;
        let step = STEPS[usize::from(*state) % STATES];
        // the two bits behind the highest one, times 8
        let column = self.range >> 3 & 0b11000;
        let least = u32::from((step >> column) as u8);
        let most = self.range - least;
        let bound = u64::from(most) << RANGE_SHIFT;
        let is_least = self.window >= bound;
        // nobody can foresee it, so that there is no branch
        *state = next_state(step, is_least);
        self.window -= if is_least { bound } else { 0 };
        let range = if is_least { least } else { most };
        let shift = range.leading_zeros() - (u32::BITS - RANGE_BITS);
        self.range = range << (shift % u32::BITS);
        self.window <<= shift % u64::BITS;
        self.filled -= shift;
        most_probable != is_least
    }

    /// A bin of equal probabilities.
    #[inline(always)]
    pub fn bypass(&mut self) -> bool {
        self.reserve(1);
        self.next_bypass() != 0
    }

    #[inline(always)]
    fn next_bypass(&mut self) -> u32 {
        // compared before the shift, which could push the highest bit out
        let bound = u64::from(self.range) << (RANGE_SHIFT - 1);
        let is_set = self.window >= bound;
        if is_set {
            self.window -= bound;
        }
        self.window <<= 1;
        self.filled -= 1;
        u32::from(is_set)
    }

    /// Up to 32 bins of equal probabilities, the first one highest.
    #[inline(always)]
    pub fn bypass_bits(&mut self, count: u32) -> u32 {
        self.reserve(count);
        (0..count).fold(0, |value, _| value << 1 | self.next_bypass())
    }

    /// Clause 9.3.3.3, `None` for values that no syntax element has.
    pub fn bypass_golomb(&mut self, order: u32) -> Option<u32> {
        const HIGHEST_ORDER: u32 = 20;
        let mut order = order;
        let mut value = 0;
        while self.bypass() {
            value += 1 << order;
            order += 1;
            if order > HIGHEST_ORDER {
                return None;
            }
        }
        Some(value + self.bypass_bits(order))
    }

    /// Clause 9.3.3.6 for a value up to `highest`.
    pub fn bypass_truncated(&mut self, highest: u32) -> u32 {
        let count = highest + 1;
        let bits = count.ilog2();
        let short = (2 << bits) - count;
        let value = self.bypass_bits(bits);
        if value < short {
            value
        } else {
            (value << 1 | u32::from(self.bypass())) - short
        }
    }

    /// Clause 9.3.4.3.6
    #[inline]
    pub const fn align(&mut self) {
        self.range = LOW_RANGE;
    }

    /// The bin in front of a possible end, clause 9.3.4.3.5.
    #[inline]
    pub fn terminate(&mut self) -> bool {
        self.reserve(1);
        self.range -= 2;
        let bound = u64::from(self.range) << RANGE_SHIFT;
        if self.window >= bound {
            return true;
        }
        if self.range < LOW_RANGE {
            self.range <<= 1;
            self.window <<= 1;
            self.filled -= 1;
        }
        false
    }

    /// Behind a [`Self::terminate`] that was the end: the last bit read has to be one and all others up to the next
    /// byte zero. Tells where that byte is.
    pub fn finish_part(&self) -> Outcome<usize> {
        self.check()?;
        let position = self.position();
        let last = self.data[(position - 1) / 8];
        let unread = (8 - position % 8) % 8;
        if last >> unread & 1 == 0 || last & ((1 << unread) - 1) != 0 {
            return Err(Fault::Invalid("end of HEVC slice data"));
        }
        Ok(position.div_ceil(8))
    }

    /// Like [`Self::finish_part`] at the end of the whole segment, where zeros may follow, and one byte that should not be
    /// there: the last slice of the conformance stream `DBLK_A_MAIN10_VIXS_3` has one.
    pub fn finish(&self) -> Outcome<()> {
        let end = self.finish_part()?;
        if self.data[end..].iter().skip(SURPLUS_BYTES).any(|&byte| byte != 0) {
            return Err(Fault::Invalid("data behind the end of an HEVC slice"));
        }
        Ok(())
    }

    /// Takes whole bytes behind the end of a part, for samples without coding.
    pub fn raw_bytes(&self, bits: usize) -> Outcome<(&'a [u8], usize)> {
        let start = self.position().div_ceil(8);
        let range: Range<usize> = start..start + bits.div_ceil(8);
        let end = range.end;
        self.data.get(range).map(|bytes| (bytes, end)).ok_or(Fault::Truncated)
    }
}

#[cold]
fn last_word(data: &[u8], next: usize) -> u64 {
    let mut bytes = [0; 8];
    let rest = data.get(next..).unwrap_or_default();
    bytes.iter_mut().zip(rest).for_each(|(to, &from)| *to = from);
    u64::from_be_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With the lowest range, bins of equal probabilities are the bits themselves behind the first one.
    fn decoder(data: &[u8]) -> ArithmeticDecoder<'_> {
        let mut decoder = ArithmeticDecoder::new(data, 0, Contexts::new(0, 26)).expect("valid start");
        decoder.align();
        decoder
    }

    #[test]
    fn exponential_numbers() {
        // 0, then 10 1, then 110 01 for orders that begin with 0, and 0 101 for one that begins with 3
        let data = [0b0010_1110, 0b0101_0100, 0, 0, 0, 0, 0, 0, 0, 0];
        let mut decoder = decoder(&data);
        let values: Vec<_> = [0, 0, 0, 3].map(|order| decoder.bypass_golomb(order)).into();
        assert_eq!(values, [Some(0), Some(2), Some(4), Some(5)]);
        let mut endless = [0xFF; 16];
        endless[0] = 0x7F;
        assert_eq!(self::decoder(&endless).bypass_golomb(0), None);
    }

    #[test]
    fn truncated_numbers() {
        // of five values the first three take two bits: 00, 10, 110, 111
        let data = [0b0001_0110, 0b1110_0000, 0, 0, 0, 0, 0, 0, 0, 0];
        let mut decoder = decoder(&data);
        let values: Vec<_> = (0..4).map(|_| decoder.bypass_truncated(4)).collect();
        assert_eq!(values, [0, 2, 3, 4]);
        assert_eq!(decoder.bypass_truncated(0), 0);
    }
}
