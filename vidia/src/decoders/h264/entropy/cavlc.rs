//! Codes of variable length for coefficients, clause 9.2, and plain numbers for everything else.

mod partitions;

pub(crate) use partitions::{MISSING, PartitionedCavlc};

use super::{
    BlockKind, Coded, Cut, Entropy, Levels, TypeContexts,
    codes::{
        Entry, PLAIN_LENGTH, PLAIN_TABLE, PLAIN_TOKENS, RUN_BITS, RUNS, TOKENS, ZEROS, ZEROS_BITS, ZEROS_DC_420,
        ZEROS_DC_422, unpack,
    },
};
use crate::decoders::{
    common::bit_reader::BitReader,
    h264::{
        bits::{to_signed, unsigned},
        fault::{Fault, Result},
        slice_header::SliceKind,
        tables::small::{CODED_PATTERNS, CODED_PATTERNS_WITH_CHROMA},
    },
};

const WRONG_COEFFICIENTS: Fault = Fault::Invalid("H.264 coefficients");
const DC_420_TABLE: usize = 4;
const DC_422_TABLE: usize = 5;

pub(crate) struct Cavlc<'a> {
    bits: BitReader<'a>,
    payload: &'a [u8],
    /// Bits in front of the end of the data.
    end: usize,
    /// Macroblocks that are still skipped, `None` when the number comes next.
    skipped: Option<u32>,
    fault: Option<Fault>,
}

impl<'a> Cavlc<'a> {
    /// `position` is the bit behind the slice header, `end` the bit that ends the data.
    pub(crate) fn new(payload: &'a [u8], (position, end): (usize, usize)) -> Self {
        let mut bits = BitReader::new(payload);
        bits.skip(position as u32);
        Self {
            bits,
            payload,
            end,
            skipped: None,
            fault: None,
        }
    }

    #[cold]
    fn fail(&mut self, fault: Fault) {
        self.fault.get_or_insert(fault);
    }

    fn number(&mut self) -> u32 {
        unsigned(&mut self.bits).unwrap_or_else(|fault| {
            self.fail(fault);
            0
        })
    }

    #[inline(always)]
    fn entry(&mut self, table: &[Entry], bits: u32) -> usize {
        let (value, length) = unpack(table[self.bits.peek(bits) as usize]);
        if length == 0 {
            self.fail(WRONG_COEFFICIENTS);
        }
        self.bits.skip(length);
        value
    }

    /// `coeff_token`: how many coefficients there are and how many ones at their end.
    #[inline(always)]
    fn token(&mut self, table: usize) -> (usize, usize) {
        let token = if table == PLAIN_TABLE {
            self.entry(&PLAIN_TOKENS, PLAIN_LENGTH)
        } else {
            const LONGEST_RUN: u32 = 15;
            let window = self.bits.window();
            let zeros = window.leading_zeros().min(LONGEST_RUN);
            let behind = (window << zeros << 1 >> (u64::BITS - 3)) as usize;
            let (token, length) = unpack(TOKENS[table][zeros as usize][behind]);
            if length == 0 {
                self.fail(WRONG_COEFFICIENTS);
            }
            self.bits.skip(length);
            token
        };
        (token / 4, token % 4)
    }

    /// Clause 9.2.2.
    #[inline(always)]
    fn levels(&mut self, ones: usize, values: &mut [i32]) {
        const ESCAPE: u32 = 15;
        const LONGEST_PREFIX: u32 = 25;
        const LONGEST_SUFFIX: u32 = 6;
        let count = values.len();
        let signs = self.bits.peek(3);
        for (index, value) in values.iter_mut().take(ones).enumerate() {
            *value = 1 - 2 * (signs >> (2 - index) & 1) as i32;
        }
        self.bits.skip(ones as u32);
        let mut suffix_length = u32::from(count > 10 && ones < 3);
        for (index, value) in values.iter_mut().enumerate().skip(ones) {
            let prefix = self.bits.window().leading_zeros();
            if prefix > LONGEST_PREFIX {
                self.fail(WRONG_COEFFICIENTS);
                return;
            }
            self.bits.skip(prefix + 1);
            let mut code = prefix.min(ESCAPE) << suffix_length;
            let suffix_bits = match (prefix, suffix_length) {
                (14, 0) => 4,
                (ESCAPE.., _) => prefix - 3,
                _ => suffix_length,
            };
            if suffix_bits > 0 {
                code += self.bits.read(suffix_bits);
            }
            if prefix >= ESCAPE {
                if suffix_length == 0 {
                    code += 15;
                }
                if prefix > ESCAPE {
                    code += (1 << (prefix - 3)) - 4096;
                }
            }
            if index == ones && ones < 3 {
                code += 2;
            }
            let half = (code / 2) as i32;
            *value = if code & 1 == 0 { half + 1 } else { -half - 1 };
            suffix_length = suffix_length.max(1);
            if value.unsigned_abs() > 3 << (suffix_length - 1) && suffix_length < LONGEST_SUFFIX {
                suffix_length += 1;
            }
        }
    }

    /// Clause 9.2.3: puts the place of every coefficient next to its value, which both begin with the last one.
    #[inline(always)]
    fn places(&mut self, kind: BlockKind, places: &mut [u8]) {
        const RUNS_IN_TABLE: usize = 7;
        const LONGEST_RUN: u32 = 14;
        let count = places.len();
        let mut left = 0;
        if count < kind.length() {
            let bits = self.bits.peek(ZEROS_BITS) as usize;
            let entry = match kind {
                BlockKind::ChromaDc { count: 4 } => ZEROS_DC_420[count - 1][bits],
                BlockKind::ChromaDc { .. } => ZEROS_DC_422[count - 1][bits],
                _ => ZEROS[count - 1][bits],
            };
            let (zeros, length) = unpack(entry);
            self.bits.skip(length);
            left = zeros;
            // the table for 16 coefficients also serves 15
            if length == 0 || count + left > kind.length() {
                self.fail(WRONG_COEFFICIENTS);
                return;
            }
        }
        let mut place = count + left;
        for (index, to) in places.iter_mut().enumerate() {
            place -= 1;
            *to = place as u8;
            if left == 0 || index + 1 == count {
                continue;
            }
            let (mut run, mut length) = unpack(RUNS[left.min(RUNS_IN_TABLE) - 1][self.bits.peek(RUN_BITS) as usize]);
            if length == 0 {
                let zeros = self.bits.window().leading_zeros();
                run = zeros as usize + 4;
                length = zeros + 1;
            }
            if run > left || run as u32 > LONGEST_RUN {
                self.fail(WRONG_COEFFICIENTS);
                return;
            }
            self.bits.skip(length);
            left -= run;
            place -= run;
        }
    }
}

impl Entropy for Cavlc<'_> {
    const IS_ARITHMETIC: bool = false;

    fn is_skipped(&mut self, _is_b: bool, _context: usize) -> Result<bool> {
        let left = match self.skipped {
            Some(left) => left,
            None => unsigned(&mut self.bits)?,
        };
        self.skipped = left.checked_sub(1);
        Ok(left > 0)
    }

    fn is_field(&mut self, _context: usize) -> bool {
        self.bits.flag()
    }

    fn macroblock_type(&mut self, _slice: SliceKind, _contexts: TypeContexts) -> Result<u32> {
        unsigned(&mut self.bits)
    }

    fn part_type(&mut self, _is_b: bool) -> Result<u32> {
        unsigned(&mut self.bits)
    }

    fn has_large_transform(&mut self, _context: usize) -> bool {
        self.bits.flag()
    }

    #[inline]
    fn intra_mode(&mut self) -> Option<u8> {
        if self.bits.flag() {
            None
        } else {
            Some(self.bits.read(3) as u8)
        }
    }

    fn chroma_mode(&mut self, _context: usize) -> Result<u8> {
        const LAST: u32 = 3;
        let mode = unsigned(&mut self.bits)?;
        if mode > LAST {
            return Err(Fault::Invalid("H.264 prediction of chroma"));
        }
        Ok(mode as u8)
    }

    #[inline]
    fn reference(&mut self, count: u32, _context: usize) -> Result<u32> {
        if count == 2 {
            return Ok(u32::from(!self.bits.flag()));
        }
        let index = unsigned(&mut self.bits)?;
        if index >= count {
            return Err(Fault::Invalid("H.264 index of a reference picture"));
        }
        Ok(index)
    }

    #[inline]
    fn difference(&mut self, _is_vertical: bool, _sum: u32) -> i32 {
        to_signed(self.number())
    }

    fn pattern(&mut self, is_intra: bool, has_chroma: bool, _luma: [u8; 2], _chroma: [u8; 2]) -> Result<u8> {
        let code = unsigned(&mut self.bits)? as usize;
        let patterns = if has_chroma {
            CODED_PATTERNS_WITH_CHROMA.get(code)
        } else {
            CODED_PATTERNS.get(code)
        };
        let patterns = patterns.ok_or(Fault::Invalid("H.264 coded block pattern"))?;
        Ok(patterns[usize::from(!is_intra)])
    }

    fn quantiser_delta(&mut self, _had_delta: bool) -> i32 {
        to_signed(self.number())
    }

    #[inline]
    fn block(&mut self, kind: BlockKind, _plane: usize, _is_field: bool, coded: Coded, levels: &mut Levels) -> usize {
        let table = match kind {
            BlockKind::ChromaDc { count: 4 } => DC_420_TABLE,
            BlockKind::ChromaDc { .. } => DC_422_TABLE,
            _ => {
                let [left, above] = coded.counts;
                let predicted = if coded.is_available == [true; 2] {
                    (left + above).div_ceil(2)
                } else {
                    left + above
                };
                match predicted {
                    0..2 => 0,
                    2..4 => 1,
                    4..8 => 2,
                    _ => PLAIN_TABLE,
                }
            }
        };
        let (count, ones) = self.token(table);
        if count == 0 {
            return 0;
        }
        if count > kind.length() {
            self.fail(WRONG_COEFFICIENTS);
            return 0;
        }
        self.levels(ones, &mut levels.values[..count]);
        self.places(kind, &mut levels.places[..count]);
        count
    }

    fn raw(&self) -> (&[u8], usize) {
        (self.payload, self.bits.position().next_multiple_of(8))
    }

    fn resume(&mut self, position: usize) {
        self.bits.skip((position - self.bits.position()) as u32);
    }

    fn cut(&self) -> Option<Cut> {
        self.skipped.is_none().then(|| Cut {
            position: self.bits.position(),
            arithmetic: None,
        })
    }

    fn is_last(&mut self) -> bool {
        self.skipped.unwrap_or(0) == 0 && self.bits.position() >= self.end
    }

    fn check(&self) -> Result<()> {
        match self.fault {
            Some(fault) => Err(fault),
            None if self.bits.position() > self.end => Err(Fault::Truncated),
            None => Ok(()),
        }
    }

    fn finish(&self) -> Result<()> {
        // `is_last` told that nothing is left
        Ok(())
    }
}
