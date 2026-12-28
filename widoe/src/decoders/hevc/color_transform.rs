//! Transform units whose residual has other colors than the picture, ITU-T H.265 clause 8.6.8.

use crate::decoders::hevc::{
    coding_unit::CodingUnit,
    fault::Outcome,
    format::{Format, Level},
    slice_decoder::SliceDecoder,
    transform::Precision,
    transform_unit::PlaneBlock,
};

/// Clause 8.6.8.2 for the three planes of a block.
fn restore_colors<L: Level>([luma, cb, cr]: [&mut [L]; 3], precisions: [Precision; 2], is_lossless: bool) {
    let [luma_depth, chroma_depth] = precisions.map(|precision| precision.depth);
    let [luma_limit, chroma_limit] = precisions.map(|precision| 1_i64 << precision.range_bits());
    let limited = |level: &L, limit: i64| i64::from(level.get()).clamp(-limit, limit - 1);
    let deepest = luma_depth.max(chroma_depth);
    // chroma has one bit less in the reversible transform
    let (up_luma, up_chroma) = if is_lossless {
        (0, 0)
    } else {
        (deepest - luma_depth, deepest - chroma_depth + 1)
    };
    let (down_luma, down_chroma) = (up_luma, up_chroma.saturating_sub(1));
    let round = |value: i64, shift: u32| L::saturate((value + (1 << shift >> 1)) >> shift);
    for ((luma, cb), cr) in luma.iter_mut().zip(cb).zip(cr) {
        let y = limited(luma, luma_limit) << up_luma;
        let (green, orange) = (
            limited(cb, chroma_limit) << up_chroma,
            limited(cr, chroma_limit) << up_chroma,
        );
        let rest = y - (green >> 1);
        let second = rest - (orange >> 1);
        *luma = round(rest + green, down_luma);
        *cb = round(second, down_chroma);
        *cr = round(second + orange, down_chroma);
    }
}

impl<F: Format> SliceDecoder<'_, F> {
    /// The residuals of all planes come before the first prediction, which does not change any of them.
    pub fn decode_transformed_colors(
        &mut self,
        unit: &CodingUnit,
        blocks: [PlaneBlock; 3],
        has_levels: [bool; 3],
        predicts_across: bool,
    ) -> Outcome<()> {
        let places = 1 << (2 * blocks[0].log2_side);
        self.has_transformed_colors = true;
        for (plane, block) in blocks.into_iter().enumerate() {
            let scale = if plane > 0 && predicts_across {
                self.parse_plane_scale(plane - 1)
            } else {
                0
            };
            self.read_block(unit, block, has_levels[plane], scale)?;
            self.scratch.colors[plane][..places].copy_from_slice(&self.scratch.levels[..places]);
            if plane == 0 && predicts_across {
                self.scratch.luma_levels.copy_from_slice(&*self.scratch.levels);
            }
        }
        self.has_transformed_colors = false;
        let precisions = [self.precision(0), self.precision(1)];
        let planes = self.scratch.colors.each_mut().map(|plane| &mut plane[..places]);
        restore_colors(planes, precisions, unit.is_lossless);
        for (plane, block) in blocks.into_iter().enumerate() {
            self.predict_intra(unit, block);
            self.scratch.levels[..places].copy_from_slice(&self.scratch.colors[plane][..places]);
            self.add_residual(block);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRECISION: Precision = Precision {
        depth: 8,
        is_extended: false,
    };

    #[test]
    fn lossless_colors_come_back() {
        // forward transform of the reversible kind: Co = R - B, t = B + (Co >> 1), Cg = G - t, Y = t + (Cg >> 1)
        for [green, blue, red] in [[10, -200, 255], [0, 1, 0], [-255, 255, -255], [7, 7, 8]] {
            let orange = red - blue;
            let middle = blue + (orange >> 1);
            let difference = green - middle;
            let (mut y, mut cb, mut cr) = (
                [(middle + (difference >> 1)) as i16],
                [difference as i16],
                [orange as i16],
            );
            restore_colors([&mut y, &mut cb, &mut cr], [PRECISION; 2], true);
            assert_eq!([y[0], cb[0], cr[0]].map(i32::from), [green, blue, red]);
        }
    }
}
