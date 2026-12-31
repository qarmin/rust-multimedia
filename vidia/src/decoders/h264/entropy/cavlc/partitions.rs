//! Slices whose coefficients come in units of their own, those of intra and those of inter macroblocks, clause 7.3.2.9.

use super::{BlockKind, Cavlc, Coded, Cut, Entropy, Levels, TypeContexts};
use crate::decoders::h264::{
    bits::payload_bits,
    fault::{Fault, Result},
    slice_header::SliceKind,
};

pub(crate) const MISSING: Fault = Fault::Invalid("H.264 slice: one of its partitions is missing");
const INTRA: usize = 0;
const INTER: usize = 1;

/// Takes every syntax element from the partition that the tables of clause 7.3.5 name.
pub(crate) struct PartitionedCavlc<'a> {
    headers: Cavlc<'a>,
    coefficients: [Cavlc<'a>; 2],
    is_missing: [bool; 2],
    /// The one that the current macroblock takes its coefficients from.
    used: usize,
}

impl<'a> PartitionedCavlc<'a> {
    /// `place` is that of the macroblocks as in [`Cavlc::new`], `coefficients` are those of intra and of inter macroblocks
    /// with the bit where they begin.
    pub(crate) fn new(payload: &'a [u8], place: (usize, usize), coefficients: [Option<(&'a [u8], usize)>; 2]) -> Self {
        Self {
            headers: Cavlc::new(payload, place),
            is_missing: coefficients.map(|partition| partition.is_none()),
            coefficients: coefficients.map(|partition| {
                let (payload, position) = partition.unwrap_or_default();
                Cavlc::new(payload, (position, payload_bits(payload).unwrap_or(0)))
            }),
            used: INTRA,
        }
    }
}

impl Entropy for PartitionedCavlc<'_> {
    const IS_ARITHMETIC: bool = false;

    fn is_skipped(&mut self, is_b: bool, context: usize) -> Result<bool> {
        self.headers.is_skipped(is_b, context)
    }

    fn is_field(&mut self, context: usize) -> bool {
        self.headers.is_field(context)
    }

    fn macroblock_type(&mut self, slice: SliceKind, contexts: TypeContexts) -> Result<u32> {
        let number = self.headers.macroblock_type(slice, contexts)?;
        let is_intra = slice.is_intra() || number >= slice.first_intra_type();
        self.used = if is_intra { INTRA } else { INTER };
        Ok(number)
    }

    fn part_type(&mut self, is_b: bool) -> Result<u32> {
        self.headers.part_type(is_b)
    }

    fn has_large_transform(&mut self, context: usize) -> bool {
        self.headers.has_large_transform(context)
    }

    fn intra_mode(&mut self) -> Option<u8> {
        self.headers.intra_mode()
    }

    fn chroma_mode(&mut self, context: usize) -> Result<u8> {
        self.headers.chroma_mode(context)
    }

    fn reference(&mut self, count: u32, context: usize) -> Result<u32> {
        self.headers.reference(count, context)
    }

    fn difference(&mut self, is_vertical: bool, sum: u32) -> i32 {
        self.headers.difference(is_vertical, sum)
    }

    fn pattern(&mut self, is_intra: bool, has_chroma: bool, luma: [u8; 2], chroma: [u8; 2]) -> Result<u8> {
        self.headers.pattern(is_intra, has_chroma, luma, chroma)
    }

    fn quantiser_delta(&mut self, had_delta: bool) -> i32 {
        self.headers.quantiser_delta(had_delta)
    }

    fn block(&mut self, kind: BlockKind, plane: usize, is_field: bool, coded: Coded, levels: &mut Levels) -> usize {
        self.coefficients[self.used].block(kind, plane, is_field, coded, levels)
    }

    fn raw(&self) -> (&[u8], usize) {
        self.coefficients[self.used].raw()
    }

    fn resume(&mut self, position: usize) {
        self.coefficients[self.used].resume(position);
    }

    fn cut(&self) -> Option<Cut> {
        None
    }

    fn is_last(&mut self) -> bool {
        self.headers.is_last()
    }

    fn check(&self) -> Result<()> {
        self.headers.check()?;
        let result = self.coefficients[self.used].check();
        if self.is_missing[self.used] {
            return result.map_err(|_| MISSING);
        }
        result
    }

    fn finish(&self) -> Result<()> {
        let has_surplus = |partition: &Cavlc<'_>| partition.bits.position() < partition.end;
        if self.coefficients.iter().any(has_surplus) {
            return Err(Fault::SurplusData);
        }
        self.headers.finish()
    }
}
