//! Prediction of motion from neighbours and from another picture, ITU-T H.265 clauses 8.5.3.2.2 to 8.5.3.2.9.

use crate::decoders::hevc::{
    coding_unit::{CodingUnit, Partition},
    format::Format,
    picture::{LOG2_STORED_MOTION, ListEntry, Motion, NO_SLOT, Vector},
    slice_decoder::SliceDecoder,
    slice_header::SliceKind,
};

const MOST_MERGE_CANDIDATES: usize = 5;

/// A prediction block, in luma samples.
#[derive(Clone, Copy, Debug)]
pub struct PredictionBlock {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
    /// Its number in the coding unit.
    pub part: usize,
}

impl PredictionBlock {
    const fn left(&self) -> isize {
        self.x as isize - 1
    }

    const fn above(&self) -> isize {
        self.y as isize - 1
    }

    const fn right_end(&self) -> isize {
        (self.x + self.width) as isize
    }

    const fn lower_end(&self) -> isize {
        (self.y + self.height) as isize
    }

    /// Blocks of 8x4 and 4x8 have only one reference.
    pub const fn is_smallest(&self) -> bool {
        self.width + self.height == 12
    }
}

/// Scales a vector by the relation of two distances in time, formulas 8-179 to 8-183.
fn scale(vector: Vector, from: i32, to: i32) -> Vector {
    let (from, to) = (from.clamp(-128, 127), to.clamp(-128, 127));
    if from == 0 {
        return vector;
    }
    let inverse = (16384 + from.abs() / 2) / from;
    let factor = ((to * inverse + 32) >> 6).clamp(-4096, 4095);
    let scaled = |value: i16| {
        let product = factor * i32::from(value);
        let magnitude = (product.abs() + 127) >> 8;
        let signed = if product < 0 { -magnitude } else { magnitude };
        signed.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
    };
    Vector {
        x: scaled(vector.x),
        y: scaled(vector.y),
    }
}

/// Candidates for the merge mode, in the order of the specification.
struct Candidates {
    entries: [Motion; MOST_MERGE_CANDIDATES],
    count: usize,
}

impl Candidates {
    const fn push(&mut self, motion: Motion) {
        if self.count < MOST_MERGE_CANDIDATES {
            self.entries[self.count] = motion;
            self.count += 1;
        }
    }

    fn get(&self, index: usize) -> Option<Motion> {
        self.entries[..self.count].get(index).copied()
    }
}

impl<F: Format> SliceDecoder<'_, F> {
    pub fn entry(&self, list: usize, reference: i8) -> Option<&ListEntry<F>> {
        self.slice.lists[list].get(usize::try_from(reference).ok()?)
    }

    pub fn slot(&self, list: usize, reference: i8) -> u8 {
        self.entry(list, reference).map_or(NO_SLOT, |entry| entry.slot)
    }

    /// Motion of the prediction block that covers a position, if it may be used, clause 6.4.2.
    fn neighbour(&self, unit: &CodingUnit, block: &PredictionBlock, x: isize, y: isize) -> Option<Motion> {
        let (unit_x, unit_y, side) = (unit.x as isize, unit.y as isize, unit.side() as isize);
        let is_same_unit = x >= unit_x && y >= unit_y && x < unit_x + side && y < unit_y + side;
        let is_available = if is_same_unit {
            // the third quarter is decoded after the second one
            !(unit.partition == Partition::Quarters
                && block.part == 1
                && y >= unit_y + side / 2
                && x < unit_x + side / 2)
        } else {
            self.is_available(block.x, block.y, x, y)
        };
        if !is_available {
            return None;
        }
        let motion = self.work.motion[self.work.unit_at(x as usize, y as usize)];
        (!motion.is_intra()).then_some(motion)
    }

    /// Clause 8.5.3.2.2
    pub fn merge(&self, unit: &CodingUnit, block: &PredictionBlock, index: usize) -> Motion {
        let log2_level = self.slice.set.log2_parallel_merge;
        let is_shared = log2_level > 2 && unit.log2_side == 3;
        let whole = PredictionBlock {
            x: unit.x,
            y: unit.y,
            width: unit.side(),
            height: unit.side(),
            part: 0,
        };
        let used = if is_shared { &whole } else { block };
        let mut motion = self.merge_candidate(unit, used, is_shared, index);
        self.round_vectors(&mut motion);
        if motion.is_bidirectional() && block.is_smallest() {
            motion.drop_second();
        }
        motion
    }

    fn merge_candidate(&self, unit: &CodingUnit, block: &PredictionBlock, is_shared: bool, index: usize) -> Motion {
        let mut candidates = Candidates {
            entries: [Motion::NONE; MOST_MERGE_CANDIDATES],
            count: 0,
        };
        self.add_spatial(unit, block, is_shared, &mut candidates);
        if let Some(motion) = candidates.get(index) {
            return motion;
        }
        let header = self.slice.header;
        let lists = if header.kind == SliceKind::Bidirectional { 2 } else { 1 };
        if header.has_temporal_motion {
            let mut motion = Motion::NONE;
            for list in 0..lists {
                if let Some(vector) = self.temporal(block, list, 0) {
                    motion.vectors[list] = vector;
                    motion.references[list] = 0;
                    motion.slots[list] = self.slot(list, 0);
                }
            }
            if !motion.is_intra() {
                candidates.push(motion);
            }
        }
        if let Some(motion) = candidates.get(index) {
            return motion;
        }
        if lists == 2 && candidates.count > 1 {
            self.add_combined(&mut candidates);
        }
        candidates
            .get(index)
            .unwrap_or_else(|| self.zero_candidate(index - candidates.count, lists))
    }

    /// Clause 8.5.3.2.3
    fn add_spatial(&self, unit: &CodingUnit, block: &PredictionBlock, is_shared: bool, candidates: &mut Candidates) {
        let log2_level = self.slice.set.log2_parallel_merge;
        let is_second = block.part == 1 && !is_shared;
        let find = |x: isize, y: isize| {
            // blocks of one region are merged side by side and cannot know each other
            let is_same_region =
                x >> log2_level == block.x as isize >> log2_level && y >> log2_level == block.y as isize >> log2_level;
            if is_same_region {
                None
            } else {
                self.neighbour(unit, block, x, y)
            }
        };
        let left = if is_second && unit.partition.is_side_by_side() {
            None
        } else {
            find(block.left(), block.lower_end() - 1)
        };
        let above = if is_second && unit.partition.is_stacked() {
            None
        } else {
            find(block.right_end() - 1, block.above())
        };
        if let Some(motion) = left {
            candidates.push(motion);
        }
        if let Some(motion) = above
            && left != above
        {
            candidates.push(motion);
        }
        let above_right = find(block.right_end(), block.above());
        if let Some(motion) = above_right
            && above_right != above
        {
            candidates.push(motion);
        }
        let below_left = find(block.left(), block.lower_end());
        if let Some(motion) = below_left
            && below_left != left
        {
            candidates.push(motion);
        }
        if candidates.count < 4 {
            let corner = find(block.left(), block.above());
            if let Some(motion) = corner
                && corner != left
                && corner != above
            {
                candidates.push(motion);
            }
        }
    }

    /// Clause 8.5.3.2.4
    fn add_combined(&self, candidates: &mut Candidates) {
        /// Table 8-7
        const PAIRS: [(usize, usize); 12] = [
            (0, 1),
            (1, 0),
            (0, 2),
            (2, 0),
            (1, 2),
            (2, 1),
            (0, 3),
            (3, 0),
            (1, 3),
            (3, 1),
            (2, 3),
            (3, 2),
        ];
        let count = candidates.count;
        for (first, second) in PAIRS.into_iter().take(count * (count - 1)) {
            if candidates.count >= self.slice.header.merge_candidates {
                return;
            }
            let (first, second) = (candidates.entries[first], candidates.entries[second]);
            if !first.uses(0) || !second.uses(1) {
                continue;
            }
            let orders = (self.entry(0, first.references[0]), self.entry(1, second.references[1]));
            let is_same_picture = match orders {
                (Some(first), Some(second)) => first.picture.order == second.picture.order,
                _ => false,
            };
            if !is_same_picture || first.vectors[0] != second.vectors[1] {
                candidates.push(Motion {
                    vectors: [first.vectors[0], second.vectors[1]],
                    references: [first.references[0], second.references[1]],
                    slots: [first.slots[0], second.slots[1]],
                });
            }
        }
    }

    /// Clause 8.5.3.2.5
    fn zero_candidate(&self, number: usize, lists: usize) -> Motion {
        let active = &self.slice.header.active;
        let references = if lists == 2 {
            active[0].min(active[1])
        } else {
            active[0]
        };
        let reference = if number < references { number as i8 } else { 0 };
        let mut motion = Motion::NONE;
        for list in 0..lists {
            motion.references[list] = reference;
            motion.slots[list] = self.slot(list, reference);
        }
        motion
    }

    /// Clause 8.5.3.2.8
    fn temporal(&self, block: &PredictionBlock, list: usize, reference: i8) -> Option<Vector> {
        let sequence = self.slice.sequence;
        let (x, y) = (block.x + block.width, block.y + block.height);
        let is_in_row = block.y >> sequence.log2_ctb == y >> sequence.log2_ctb;
        let is_inside = x < sequence.width as usize && y < sequence.height as usize;
        let below = if is_in_row && is_inside {
            self.collocated((x, y), list, reference)
        } else {
            None
        };
        below.or_else(|| {
            let middle = (block.x + block.width / 2, block.y + block.height / 2);
            self.collocated(middle, list, reference)
        })
    }

    /// Clause 8.5.3.2.9
    fn collocated(&self, (x, y): (usize, usize), list: usize, reference: i8) -> Option<Vector> {
        let place = self.slice.header.collocated?;
        let picture = &self.slice.lists[place.list].get(place.index)?.picture;
        let row = y >> LOG2_STORED_MOTION;
        let motion = picture.motion.read(row..row + 1)[x >> LOG2_STORED_MOTION];
        let source = match motion.is_used {
            [false, false] => return None,
            [false, true] => 1,
            [true, false] => 0,
            [true, true] if self.has_no_later_reference => list,
            [true, true] => 1 - place.list,
        };
        let target = self.entry(list, reference)?;
        if target.is_long_term != motion.is_long_term[source] {
            return None;
        }
        let vector = motion.vectors[source];
        let (own, other) = (
            self.slice.order.wrapping_sub(target.picture.order),
            picture.order.wrapping_sub(motion.orders[source]),
        );
        Some(if target.is_long_term || own == other {
            vector
        } else {
            scale(vector, other, own)
        })
    }

    /// The prediction of a vector that a difference is added to, clauses 8.5.3.2.6 and 8.5.3.2.7.
    pub fn predict_vector(
        &self,
        unit: &CodingUnit,
        block: &PredictionBlock,
        (list, reference): (usize, i8),
        uses_second: bool,
    ) -> Vector {
        let Some(target) = self.entry(list, reference) else {
            return Vector::default();
        };
        let left = [
            self.neighbour(unit, block, block.left(), block.lower_end()),
            self.neighbour(unit, block, block.left(), block.lower_end() - 1),
        ];
        let above = [
            self.neighbour(unit, block, block.right_end(), block.above()),
            self.neighbour(unit, block, block.right_end() - 1, block.above()),
            self.neighbour(unit, block, block.left(), block.above()),
        ];
        let has_left = left.iter().any(Option::is_some);
        let mut from_left = self
            .same_reference(&left, list, target)
            .or_else(|| self.any_reference(&left, list, target));
        let mut from_above = self.same_reference(&above, list, target);
        if !has_left {
            if from_above.is_some() {
                from_left = from_above;
            }
            from_above = self.any_reference(&above, list, target);
        }
        if from_left == from_above {
            from_above = None;
        }
        let mut candidates = from_left.into_iter().chain(from_above);
        let index = usize::from(uses_second);
        let count = usize::from(from_left.is_some()) + usize::from(from_above.is_some());
        if let Some(vector) = candidates.nth(index) {
            return vector;
        }
        if index == count
            && self.slice.header.has_temporal_motion
            && let Some(vector) = self.temporal(block, list, reference)
        {
            return vector;
        }
        Vector::default()
    }

    /// The vector of the first neighbour that refers to the same picture.
    fn same_reference(&self, neighbours: &[Option<Motion>], list: usize, target: &ListEntry<F>) -> Option<Vector> {
        neighbours.iter().flatten().find_map(|motion| {
            [list, 1 - list].into_iter().find_map(|list| {
                let entry = self.entry(list, motion.references[list])?;
                (entry.picture.order == target.picture.order).then_some(motion.vectors[list])
            })
        })
    }

    /// The vector of the first neighbour with a reference of the same kind, scaled to the distance of the target.
    fn any_reference(&self, neighbours: &[Option<Motion>], list: usize, target: &ListEntry<F>) -> Option<Vector> {
        neighbours.iter().flatten().find_map(|motion| {
            [list, 1 - list].into_iter().find_map(|list| {
                let entry = self.entry(list, motion.references[list])?;
                if entry.is_long_term != target.is_long_term {
                    return None;
                }
                let vector = motion.vectors[list];
                if entry.is_long_term {
                    return Some(vector);
                }
                let order = self.slice.order;
                let distance = |entry: &ListEntry<F>| order.wrapping_sub(entry.picture.order);
                Some(scale(vector, distance(entry), distance(target)))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vectors_scale_with_the_distance() {
        let vector = Vector { x: 100, y: -7 };
        assert_eq!(scale(vector, 3, 3), vector);
        assert_eq!(scale(vector, 2, 1), Vector { x: 50, y: -3 });
        assert_eq!(scale(vector, 1, -2), Vector { x: -200, y: 14 });
        let largest = Vector {
            x: i16::MAX,
            y: i16::MIN,
        };
        assert_eq!(
            scale(largest, 1, 100),
            Vector {
                x: i16::MAX,
                y: i16::MIN
            }
        );
    }
}
