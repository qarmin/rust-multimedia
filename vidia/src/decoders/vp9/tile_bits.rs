//! Where the decisions of a tile come from: its data, or what a repair makes of it.

use super::{
    adaptation::Counts,
    block::BlockSize,
    parser::Place,
    residual::{BlockProbabilities, Coefficients, Extent, Target},
};
use crate::decoders::common::bool_decoder::{BoolDecoder, Decisions};

pub(super) trait TileBits: Decisions {
    /// A decision that is `plain` in blocks that only repeat the picture before. All others are `false` there.
    #[inline]
    fn bool_or(&mut self, probability: u8, _plain: bool) -> bool {
        self.bool(probability)
    }

    fn coefficients(
        &mut self,
        coefficients: &mut Coefficients,
        probabilities: &BlockProbabilities,
        counts: &mut Counts,
        target: &Target,
        context: usize,
    ) -> Extent;

    /// Called behind every block. `is_faulty` from the first one on that no encoder writes.
    #[inline]
    fn end_block(&mut self, _place: Place, _size: BlockSize, _is_faulty: bool) {}
}

impl TileBits for BoolDecoder<'_> {
    #[inline]
    fn coefficients(
        &mut self,
        coefficients: &mut Coefficients,
        probabilities: &BlockProbabilities,
        counts: &mut Counts,
        target: &Target,
        context: usize,
    ) -> Extent {
        coefficients.read(self, probabilities, counts, target, context)
    }
}
