//! Binarizations and contexts of CABAC, clauses 9.3.2 and 9.3.3.

use super::{
    BlockKind, Coded, Cut, Entropy, Levels, TypeContexts,
    engine::Engine,
    levels::{BLOCK_CONTEXTS, block, category, exponential},
};
use crate::decoders::h264::{
    bits::to_signed,
    fault::{Fault, Result},
    slice_header::SliceKind,
};

// first contexts of the elements, table 9-34
const INTRA_TYPE: usize = 3;
const SKIP_P: usize = 11;
const TYPE_P: usize = 14;
const INTRA_TYPE_P: usize = 17;
const PART_P: usize = 21;
const SKIP_B: usize = 24;
const TYPE_B: usize = 27;
const INTRA_TYPE_B: usize = 32;
const PART_B: usize = 36;
const DIFFERENCES: [usize; 2] = [40, 47];
const REFERENCE: usize = 54;
const QUANTISER_DELTA: usize = 60;
const CHROMA_MODE: usize = 64;
const IS_PREDICTED_MODE: usize = 68;
const INTRA_MODE: usize = 69;
const FIELD: usize = 70;
const LUMA_PATTERN: usize = 73;
const CHROMA_PATTERN: usize = 77;
const LARGE_TRANSFORM: usize = 399;

const WRONG_CODE: Fault = Fault::Invalid("H.264 macroblock: a number is too large");

pub(crate) struct Cabac<'a> {
    engine: Engine<'a>,
    payload: &'a [u8],
    /// Bits in front of the end of the data.
    end: usize,
    is_wrong: bool,
    has_large_flags: bool,
}

impl<'a> Cabac<'a> {
    /// `position` is the bit behind the slice header, `end` the bit that ends the data.
    pub(crate) fn new(
        payload: &'a [u8],
        (position, end): (usize, usize),
        table: u32,
        quantiser: i32,
        has_large_flags: bool,
    ) -> Result<Self> {
        let start = position.div_ceil(8);
        let mut filler = (position..start * 8).map(|bit| payload.get(bit / 8).map(|byte| byte >> (7 - bit % 8) & 1));
        // they have to be ones, but an encoder of Flash videos writes zeros
        let first = filler.next().flatten();
        if position < start * 8 && (first.is_none() || !filler.all(|bit| bit == first)) {
            return Err(Fault::Invalid("H.264 slice: bits in front of its data"));
        }
        Ok(Self {
            engine: Engine::new(payload, start, table as usize, quantiser),
            payload,
            end,
            is_wrong: false,
            has_large_flags,
        })
    }

    /// Table 9-36 behind its first bin.
    fn whole_intra_type(&mut self, base: usize, steps: [usize; 5]) -> u32 {
        const RAW: u32 = 25;
        if self.engine.terminate() {
            return RAW;
        }
        let mut number = 1;
        if self.engine.decide(base + steps[0]) {
            number += 12;
        }
        if self.engine.decide(base + steps[1]) {
            number += 4;
            if self.engine.decide(base + steps[2]) {
                number += 4;
            }
        }
        if self.engine.decide(base + steps[3]) {
            number += 2;
        }
        number + u32::from(self.engine.decide(base + steps[4]))
    }

    fn intra_type(&mut self, context: usize) -> u32 {
        if !self.engine.decide(INTRA_TYPE + context) {
            return 0;
        }
        self.whole_intra_type(INTRA_TYPE, [3, 4, 5, 6, 7])
    }

    /// In P and B slices.
    fn intra_type_between(&mut self, base: usize) -> u32 {
        if !self.engine.decide(base) {
            return 0;
        }
        self.whole_intra_type(base, [1, 2, 2, 3, 3])
    }

    /// Table 9-37.
    fn type_p(&mut self) -> u32 {
        const INTRA: u32 = 5;
        if self.engine.decide(TYPE_P) {
            return INTRA + self.intra_type_between(INTRA_TYPE_P);
        }
        if self.engine.decide(TYPE_P + 1) {
            if self.engine.decide(TYPE_P + 3) { 1 } else { 2 }
        } else if self.engine.decide(TYPE_P + 2) {
            3
        } else {
            0
        }
    }

    fn type_b(&mut self, context: usize) -> u32 {
        const INTRA: u32 = 23;
        const ONLY_FROM_ONE_LIST: u32 = 1;
        if !self.engine.decide(TYPE_B + context) {
            return 0;
        }
        if !self.engine.decide(TYPE_B + 3) {
            return ONLY_FROM_ONE_LIST + u32::from(self.engine.decide(TYPE_B + 5));
        }
        let mut code = u32::from(self.engine.decide(TYPE_B + 4));
        for _ in 0..3 {
            code = code << 1 | u32::from(self.engine.decide(TYPE_B + 5));
        }
        match code {
            0..8 => 3 + code,
            13 => INTRA + self.intra_type_between(INTRA_TYPE_B),
            14 => 11,
            15 => 22,
            _ => 12 + ((code - 8) << 1 | u32::from(self.engine.decide(TYPE_B + 5))),
        }
    }

    /// Table 9-38.
    fn part_type_b(&mut self) -> u32 {
        if !self.engine.decide(PART_B) {
            return 0;
        }
        if !self.engine.decide(PART_B + 1) {
            return 1 + u32::from(self.engine.decide(PART_B + 3));
        }
        let mut code = 0;
        let mut bins = 2;
        if self.engine.decide(PART_B + 2) {
            if self.engine.decide(PART_B + 3) {
                return 11 + u32::from(self.engine.decide(PART_B + 3));
            }
            code = 1;
        }
        while bins > 0 {
            code = code << 1 | u32::from(self.engine.decide(PART_B + 3));
            bins -= 1;
        }
        3 + code
    }
}

impl Entropy for Cabac<'_> {
    const IS_ARITHMETIC: bool = true;

    #[inline]
    fn is_skipped(&mut self, is_b: bool, context: usize) -> Result<bool> {
        Ok(self.engine.decide(context + if is_b { SKIP_B } else { SKIP_P }))
    }

    fn is_field(&mut self, context: usize) -> bool {
        self.engine.decide(FIELD + context)
    }

    fn macroblock_type(&mut self, slice: SliceKind, contexts: TypeContexts) -> Result<u32> {
        Ok(match slice {
            SliceKind::I => self.intra_type(contexts.intra),
            SliceKind::P | SliceKind::SwitchingP => self.type_p(),
            SliceKind::B => self.type_b(contexts.bidirectional),
            SliceKind::SwitchingI => return Err(Fault::Unsupported("SI slices with arithmetic coding")),
        })
    }

    fn part_type(&mut self, is_b: bool) -> Result<u32> {
        Ok(if is_b {
            self.part_type_b()
        } else if self.engine.decide(PART_P) {
            0
        } else if !self.engine.decide(PART_P + 1) {
            1
        } else if self.engine.decide(PART_P + 2) {
            2
        } else {
            3
        })
    }

    fn has_large_transform(&mut self, context: usize) -> bool {
        self.engine.decide(LARGE_TRANSFORM + context)
    }

    #[inline]
    fn intra_mode(&mut self) -> Option<u8> {
        if self.engine.decide(IS_PREDICTED_MODE) {
            return None;
        }
        Some((0..3).fold(0, |mode, bit| mode | u8::from(self.engine.decide(INTRA_MODE)) << bit))
    }

    fn chroma_mode(&mut self, context: usize) -> Result<u8> {
        if !self.engine.decide(CHROMA_MODE + context) {
            return Ok(0);
        }
        if !self.engine.decide(CHROMA_MODE + 3) {
            return Ok(1);
        }
        Ok(2 + u8::from(self.engine.decide(CHROMA_MODE + 3)))
    }

    #[inline]
    fn reference(&mut self, count: u32, context: usize) -> Result<u32> {
        let mut index = 0;
        let mut context = context;
        while self.engine.decide(REFERENCE + context) {
            index += 1;
            context = if index == 1 { 4 } else { 5 };
            if index >= count {
                return Err(Fault::Invalid("H.264 index of a reference picture"));
            }
        }
        Ok(index)
    }

    #[inline]
    fn difference(&mut self, is_vertical: bool, sum: u32) -> i32 {
        const LONGEST_PREFIX: u32 = 9;
        const BITS: u32 = 3;
        let base = DIFFERENCES[usize::from(is_vertical)];
        let context = usize::from(sum > 2) + usize::from(sum > 32);
        if !self.engine.decide(base + context) {
            return 0;
        }
        let mut value = 1;
        while value < LONGEST_PREFIX && self.engine.decide(base + (2 + value as usize).min(6)) {
            value += 1;
        }
        if value == LONGEST_PREFIX {
            let mut run = self.engine.run();
            value += exponential(&mut run, BITS, &mut self.is_wrong);
            let end = run.end();
            self.engine.go_on(end);
        }
        if self.engine.bypass() {
            -(value as i32)
        } else {
            value as i32
        }
    }

    fn pattern(&mut self, _is_intra: bool, has_chroma: bool, [left, above]: [u8; 2], chroma: [u8; 2]) -> Result<u8> {
        // the condition is true for blocks without coefficients
        let empty = |pattern: u8, block: u8| usize::from(!pattern >> block & 1);
        let mut luma = 0;
        for block in 0..4 {
            let beside = if block & 1 == 0 {
                empty(left, block + 1)
            } else {
                empty(luma, block - 1)
            };
            let over = if block & 2 == 0 {
                empty(above, block + 2)
            } else {
                empty(luma, block - 2)
            };
            luma |= u8::from(self.engine.decide(LUMA_PATTERN + beside + 2 * over)) << block;
        }
        if !has_chroma {
            return Ok(luma);
        }
        let context = |least: u8| usize::from(chroma[0] >= least) + 2 * usize::from(chroma[1] >= least);
        let colour = if self.engine.decide(CHROMA_PATTERN + context(1)) {
            1 + u8::from(self.engine.decide(CHROMA_PATTERN + 4 + context(2)))
        } else {
            0
        };
        Ok(luma | colour << 4)
    }

    fn quantiser_delta(&mut self, had_delta: bool) -> i32 {
        const LARGEST: u32 = 2 * 52 + 24;
        if !self.engine.decide(QUANTISER_DELTA + usize::from(had_delta)) {
            return 0;
        }
        let mut code = 1;
        let mut context = QUANTISER_DELTA + 2;
        while self.engine.decide(context) {
            code += 1;
            context = QUANTISER_DELTA + 3;
            if code > LARGEST {
                self.is_wrong = true;
                break;
            }
        }
        to_signed(code)
    }

    #[inline]
    fn block(&mut self, kind: BlockKind, plane: usize, is_field: bool, coded: Coded, levels: &mut Levels) -> usize {
        let contexts = &BLOCK_CONTEXTS[category(kind, plane)];
        if kind != BlockKind::Large || self.has_large_flags {
            let context = usize::from(coded.counts[0] != 0) + 2 * usize::from(coded.counts[1] != 0);
            if !self.engine.decide(contexts.coded + context) {
                return 0;
            }
        }
        block(&mut self.engine, kind, contexts, is_field, levels, &mut self.is_wrong)
    }

    fn raw(&self) -> (&[u8], usize) {
        (self.payload, self.engine.position().next_multiple_of(8))
    }

    fn resume(&mut self, position: usize) {
        self.engine.restart(position / 8);
    }

    fn cut(&self) -> Option<Cut> {
        Some(Cut {
            position: self.engine.position(),
            arithmetic: Some(self.engine.interval()),
        })
    }

    #[inline]
    fn is_last(&mut self) -> bool {
        self.engine.terminate()
    }

    #[inline]
    fn check(&self) -> Result<()> {
        if self.is_wrong {
            Err(WRONG_CODE)
        } else if self.engine.is_overread() {
            Err(Fault::Truncated)
        } else {
            Ok(())
        }
    }

    fn finish(&self) -> Result<()> {
        /// The encoder of `YouTube` writes 4 to 6 bits more than the arithmetic decoder takes and an older one ends the data twice, x264
        /// fills up the byte.
        const MOST_EXTRA_BITS: usize = 8;
        // the last bit that the engine took is the one that ends the data
        let (last, end) = (self.engine.position() - 1, self.end);
        if last > end {
            Err(Fault::Truncated)
        } else if end - last > MOST_EXTRA_BITS {
            Err(Fault::SurplusData)
        } else {
            Ok(())
        }
    }
}
