//! Strength of the edges between blocks, found while the blocks are decoded, ITU-T H.265 clauses 8.7.2.1 to 8.7.2.4.

use crate::decoders::hevc::{
    coding_unit::CodingUnit,
    format::Format,
    picture::{LOG2_CELL, LOG2_UNIT, Motion, Vector},
    slice_decoder::SliceDecoder,
};

const CELL_MASK: usize = (1 << LOG2_CELL) - 1;
/// Of an edge next to intra prediction, the only one that changes chroma.
pub const INTRA_EDGE: u8 = 2;
/// Of an edge next to coefficients or between different motion.
const WEAK_EDGE: u8 = 1;

/// Whether the deblocking filter works on the borders of the current tree block, and at all.
#[derive(Clone, Copy, Default)]
pub struct FilteredBorders {
    pub inside: bool,
    pub left: bool,
    pub above: bool,
}

/// Sides of a block, as parameters of [`SliceDecoder::mark_edge`].
const LEFT: bool = true;
const ABOVE: bool = false;

#[inline]
const fn is_far(first: Vector, second: Vector) -> bool {
    /// One whole sample.
    const DISTANCE: u32 = 4;
    (first.x as i32 - second.x as i32).unsigned_abs() >= DISTANCE
        || (first.y as i32 - second.y as i32).unsigned_abs() >= DISTANCE
}

/// Whether the predictions of two blocks differ enough to be filtered. Both have motion.
fn is_different(first: &Motion, second: &Motion) -> bool {
    let ([a, b], [c, d]) = (first.slots, second.slots);
    let ([va, vb], [vc, vd]) = (first.vectors, second.vectors);
    // the number of an unused list and its vector are the same in all blocks
    let is_straight = a == c && b == d;
    let is_crossed = a == d && b == c;
    match (is_straight, is_crossed) {
        (true, true) => (is_far(va, vc) || is_far(vb, vd)) && (is_far(va, vd) || is_far(vb, vc)),
        (true, false) => is_far(va, vc) || is_far(vb, vd),
        (false, true) => is_far(va, vd) || is_far(vb, vc),
        (false, false) => true,
    }
}

impl<F: Format> SliceDecoder<'_, F> {
    /// The left and the upper edge of a transform block or of a unit without them.
    pub fn mark_transform_edges(&mut self, x: usize, y: usize, side: usize) {
        self.mark_edge::<LEFT>((x, y), side, true);
        self.mark_edge::<ABOVE>((x, y), side, true);
    }

    /// Edges between the parts of a unit. Its outer ones are those of its transform tree.
    pub fn mark_prediction_edges(&mut self, unit: &CodingUnit) {
        let quarter = unit.side() / 4;
        for part in unit.partition.parts() {
            let [x, y, width, height] = part.map(|place| place * quarter);
            if x > 0 {
                self.mark_edge::<LEFT>((unit.x + x, unit.y + y), height, false);
            }
            if y > 0 {
                self.mark_edge::<ABOVE>((unit.x + x, unit.y + y), width, false);
            }
        }
    }

    fn mark_edge<const IS_LEFT: bool>(&mut self, (x, y): (usize, usize), length: usize, is_transform: bool) {
        let place = if IS_LEFT { x } else { y };
        if place & CELL_MASK != 0 || !self.filtered.inside || !self.work.has_samples {
            return;
        }
        if place & ((1 << self.slice.sequence.log2_ctb) - 1) == 0 {
            let is_filtered = if IS_LEFT {
                self.filtered.left
            } else {
                self.filtered.above
            };
            if !is_filtered {
                return;
            }
        }
        let work = &mut *self.work;
        let unit = work.unit_at(x, y);
        let (back, step, cell_step) = if IS_LEFT {
            (1, work.units, work.cells)
        } else {
            (work.units, 1, 1)
        };
        let cell = work.cell_at(x, y);
        // the place of the first unit in its cell along the edge
        let half = (if IS_LEFT { y } else { x }) >> LOG2_UNIT & 1;
        let count = length >> LOG2_UNIT;
        let last = unit + (count - 1) * step;
        let (own_motion, other_motion) = (&work.motion[unit..=last], &work.motion[unit - back..=last - back]);
        let (own_coded, other_coded) = (&work.is_coded[unit..=last], &work.is_coded[unit - back..=last - back]);
        let edges = if IS_LEFT {
            &mut work.vertical_edges
        } else {
            &mut work.horizontal_edges
        };
        for index in 0..count {
            let at = index * step;
            let (own, other) = (&own_motion[at], &other_motion[at]);
            let strength = if own.is_intra() || other.is_intra() {
                INTRA_EDGE
            } else if is_transform && (own_coded[at] | other_coded[at]) || own != other && is_different(own, other) {
                WEAK_EDGE
            } else {
                continue;
            };
            let along = half + index;
            let marked = &mut edges[cell + along / 2 * cell_step][along % 2];
            *marked = strength.max(*marked);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::hevc::picture::NO_SLOT;

    const fn motion(slots: [u8; 2], vectors: [(i16, i16); 2]) -> Motion {
        let [(x0, y0), (x1, y1)] = vectors;
        Motion {
            vectors: [Vector { x: x0, y: y0 }, Vector { x: x1, y: y1 }],
            references: [
                if slots[0] == NO_SLOT { -1 } else { 0 },
                if slots[1] == NO_SLOT { -1 } else { 0 },
            ],
            slots,
        }
    }

    #[test]
    fn motion_counts_by_picture_and_not_by_list() {
        let first = motion([3, NO_SLOT], [(8, 0), (0, 0)]);
        assert!(!is_different(&first, &motion([NO_SLOT, 3], [(0, 0), (11, 3)])));
        assert!(is_different(&first, &motion([NO_SLOT, 3], [(0, 0), (12, 0)])));
        assert!(is_different(&first, &motion([4, NO_SLOT], [(8, 0), (0, 0)])));
        assert!(is_different(&first, &motion([3, 3], [(8, 0), (8, 0)])));
        let both = motion([3, 3], [(0, 0), (40, 0)]);
        assert!(!is_different(&both, &motion([3, 3], [(40, 0), (0, 0)])));
        assert!(is_different(&both, &motion([3, 3], [(0, 0), (0, 0)])));
    }
}
