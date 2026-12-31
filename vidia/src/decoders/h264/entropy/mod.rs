//! Syntax elements of slice data in both ways of coding, behind one trait.

pub(crate) mod cabac;
pub(crate) mod cavlc;
mod codes;
pub(crate) mod engine;
mod levels;

use crate::decoders::h264::{fault::Result, slice_header::SliceKind};

/// Kinds of transform blocks, clause 7.3.5.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlockKind {
    /// DC of all 4x4 blocks of a macroblock that is predicted as a whole.
    LumaDc,
    /// The other coefficients of these blocks.
    LumaAc,
    Luma,
    /// With 8x8 coefficients.
    Large,
    ChromaDc {
        count: u8,
    },
    ChromaAc,
}

impl BlockKind {
    pub(crate) const fn length(self) -> usize {
        match self {
            Self::LumaDc | Self::Luma => 16,
            Self::LumaAc | Self::ChromaAc => 15,
            Self::Large => 64,
            Self::ChromaDc { count } => count as usize,
        }
    }
}

/// Coefficients that are not zero, with their places in the scan.
pub(crate) struct Levels {
    pub(crate) places: [u8; 64],
    pub(crate) values: [i32; 64],
}

impl Levels {
    pub(crate) const fn new() -> Self {
        Self {
            places: [0; 64],
            values: [0; 64],
        }
    }
}

/// Behind a macroblock, where the data of a slice can be ended.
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

/// What neighbours tell about the type of a macroblock: how many of the left and the upper one have the property.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct TypeContexts {
    /// Available and not predicted in blocks of 4x4 or 8x8.
    pub(crate) intra: usize,
    /// Available and neither skipped nor direct as a whole.
    pub(crate) bidirectional: usize,
}

/// How the number of coefficients of a block is predicted.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Coded {
    /// Of the left and the upper block, for CABAC whether there are any.
    pub(crate) counts: [u8; 2],
    pub(crate) is_available: [bool; 2],
}

/// Contexts are the sums of the clauses in 9.3.3.1.1. Methods that return no error leave it to
/// [`Entropy::check`].
pub(crate) trait Entropy {
    const IS_ARITHMETIC: bool;

    fn is_skipped(&mut self, is_b: bool, context: usize) -> Result<bool>;
    fn is_field(&mut self, context: usize) -> bool;
    /// `mb_type`
    fn macroblock_type(&mut self, slice: SliceKind, contexts: TypeContexts) -> Result<u32>;
    /// `sub_mb_type`
    fn part_type(&mut self, is_b: bool) -> Result<u32>;
    fn has_large_transform(&mut self, context: usize) -> bool;
    /// `None` for the predicted mode.
    fn intra_mode(&mut self) -> Option<u8>;
    fn chroma_mode(&mut self, context: usize) -> Result<u8>;
    /// Index of a reference out of `count`.
    fn reference(&mut self, count: u32, context: usize) -> Result<u32>;
    /// One component of `mvd_lX`; `sum` is that of the neighbours.
    fn difference(&mut self, is_vertical: bool, sum: u32) -> i32;
    /// `coded_block_pattern`. `luma` holds the patterns of the left and the upper macroblock as the 8x8 blocks next to this
    /// one, `chroma` those of chroma.
    fn pattern(&mut self, is_intra: bool, has_chroma: bool, luma: [u8; 2], chroma: [u8; 2]) -> Result<u8>;
    fn quantiser_delta(&mut self, had_delta: bool) -> i32;
    /// Returns how many coefficients there are.
    fn block(&mut self, kind: BlockKind, plane: usize, is_field: bool, coded: Coded, levels: &mut Levels) -> usize;
    /// Samples of a macroblock without prediction: the data and the bit where they begin.
    fn raw(&self) -> (&[u8], usize);
    /// Goes on at this bit.
    fn resume(&mut self, position: usize);
    /// `None` where the next macroblock is known to be skipped or not.
    fn cut(&self) -> Option<Cut>;
    /// Whether the macroblock, or the pair, was the last one.
    fn is_last(&mut self) -> bool;
    /// Fails when a code was wrong or the data has ended before.
    fn check(&self) -> Result<()>;
    /// Whether the data ends right behind the last macroblock.
    fn finish(&self) -> Result<()>;
}
