//! Prediction and reading of motion vectors, VP9 bitstream specification, sections 6.4.19 to 6.5.

use super::{
    adaptation::VectorCounts,
    block::{BlockInfo, BlockSize, Mode, Reference, Vector},
    parser::{Parser, Place, ReadTree},
    probabilities::VectorProbabilities,
    tables::{VECTOR_CANDIDATES, VECTOR_CLASS_TREE, VECTOR_FRACTION_TREE, VECTOR_JOINT_TREE},
    tile_bits::TileBits,
};

/// How far a predicted vector may point out of the picture, in eighths of a sample.
const CANDIDATE_BORDER: i32 = 16 << 3;
const BEST_BORDER: i32 = (160 - 4) << 3;
/// Predictions from this many samples on have no eighths.
const LARGE_VECTOR: u16 = 8;
/// Vectors have to stay below this.
const VECTOR_LIMIT: i32 = 1 << 14;
/// Neighbours that come first and give the context of the mode.
const NEAREST_NEIGHBOURS: usize = 2;
/// Part of a neighbour next to a part of this block, for neighbours to the left and above.
const TOUCHING_PART: [[usize; 2]; 4] = [[1, 2], [1, 3], [3, 2], [3, 3]];
/// Part that stands for the whole block.
const WHOLE: usize = 3;

/// Contexts of the inter mode by the sum of the values of two neighbours: 9 for intra blocks, 3 for no motion, 1 for a
/// new vector.
const fn mode_context(sum: u32) -> usize {
    match sum {
        0 => 2,
        1 | 4 => 3,
        2 => 4,
        3 => 1,
        6 => 0,
        18 => 6,
        _ => 5,
    }
}

const fn mode_value(mode: Mode) -> u32 {
    match mode {
        Mode::Nearest | Mode::Near => 0,
        Mode::Zero => 3,
        Mode::New => 1,
        _ => 9,
    }
}

impl Vector {
    const fn is_small(self) -> bool {
        self.row.unsigned_abs() >> 3 < LARGE_VECTOR && self.column.unsigned_abs() >> 3 < LARGE_VECTOR
    }

    const fn negated(self) -> Self {
        Self {
            row: self.row.wrapping_neg(),
            column: self.column.wrapping_neg(),
        }
    }

    /// Without the last bit, towards zero.
    const fn without_eighths(self) -> Self {
        Self {
            row: self.row - self.row % 2,
            column: self.column - self.column % 2,
        }
    }
}

/// Up to two different vectors.
#[derive(Default)]
struct Candidates {
    vectors: [Vector; 2],
    count: usize,
}

impl Candidates {
    fn add(&mut self, vector: Vector) {
        if self.count == 0 || self.count == 1 && vector != self.vectors[0] {
            self.vectors[self.count] = vector;
            self.count += 1;
        }
    }

    const fn is_full(&self) -> bool {
        self.count == self.vectors.len()
    }

    fn add_of_same(&mut self, block: &BlockInfo, reference: Reference) {
        if let Some(place) = block.references.iter().position(|&other| other == reference) {
            self.add(block.vectors[place][WHOLE]);
        }
    }

    /// Vectors to other frames are turned around when those lie on the other side in time.
    fn add_of_other(&mut self, block: &BlockInfo, reference: Reference, sign_bias: [bool; 4]) {
        let vectors = block.vectors.map(|parts| parts[WHOLE]);
        for place in 0..2 {
            let other = block.references[place];
            if other == Reference::None || other == reference || place == 1 && vectors[0] == vectors[1] {
                continue;
            }
            let is_opposite = sign_bias[other as usize] != sign_bias[reference as usize];
            self.add(if is_opposite {
                vectors[place].negated()
            } else {
                vectors[place]
            });
        }
    }
}

/// The best predictions of the vector of a block.
#[derive(Clone, Copy, Default)]
pub(super) struct Predictions {
    pub(super) nearest: Vector,
    pub(super) near: Vector,
}

impl<B: TileBits> Parser<'_, B> {
    fn clamp_vector(&self, vector: Vector, place: Place, size: BlockSize, border: i32) -> Vector {
        let clamp = |value: i16, position: usize, length: usize, end: usize| {
            let before = -(position as i32 * 64);
            let behind = (end as i32 - length as i32 - position as i32) * 64;
            // the bounds cross where a block hangs out of a small picture
            i32::from(value).min(behind + border).max(before - border) as i16
        };
        Vector {
            row: clamp(vector.row, place.row, size.rows(), self.frame.rows),
            column: clamp(vector.column, place.column, size.columns(), self.frame.columns),
        }
    }

    fn neighbour(&self, place: Place, [row, column]: [i8; 2]) -> Option<&BlockInfo> {
        let row = place.row.checked_add_signed(isize::from(row))?;
        let column = place.column.checked_add_signed(isize::from(column))?;
        (row < self.frame.rows && self.columns.contains(&column))
            .then(|| &self.blocks[row * self.frame.columns + column])
    }

    /// Context of the inter mode of a block.
    pub(super) fn inter_mode_context(&self, place: Place, size: BlockSize) -> usize {
        let nearest = &VECTOR_CANDIDATES[size as usize][..NEAREST_NEIGHBOURS];
        let neighbours = nearest.iter().filter_map(|&offset| self.neighbour(place, offset));
        mode_context(neighbours.map(|block| mode_value(block.mode)).sum())
    }

    /// Searches the neighbours and the frame before, for one of the four parts of a block below 8x8 or for all of it.
    fn find_vectors(&self, place: Place, size: BlockSize, reference: Reference, part: Option<usize>) -> [Vector; 2] {
        let mut found = Candidates::default();
        self.collect_vectors(&mut found, place, size, reference, part);
        found
            .vectors
            .map(|vector| self.clamp_vector(vector, place, size, CANDIDATE_BORDER))
    }

    fn collect_vectors(
        &self,
        found: &mut Candidates,
        place: Place,
        size: BlockSize,
        reference: Reference,
        part: Option<usize>,
    ) {
        let offsets = &VECTOR_CANDIDATES[size as usize];
        let (nearest, others) = offsets.split_at(NEAREST_NEIGHBOURS);
        for &offset in nearest {
            let Some(block) = self.neighbour(place, offset) else {
                continue;
            };
            if let Some(index) = block.references.iter().position(|&other| other == reference) {
                let touching = part.map_or(WHOLE, |part| TOUCHING_PART[part][usize::from(offset[1] == 0)]);
                found.add(block.vectors[index][touching]);
            }
        }
        for &offset in others {
            if found.is_full() {
                return;
            }
            if let Some(block) = self.neighbour(place, offset) {
                found.add_of_same(block, reference);
            }
        }
        let before = self
            .frame
            .previous_blocks
            .map(|blocks| &blocks[place.row * self.frame.columns + place.column]);
        if let Some(block) = before {
            found.add_of_same(block, reference);
        }
        let sign_bias = self.frame.header.sign_bias;
        for &offset in offsets {
            if found.is_full() {
                return;
            }
            if let Some(block) = self.neighbour(place, offset) {
                found.add_of_other(block, reference, sign_bias);
            }
        }
        if let Some(block) = before {
            found.add_of_other(block, reference, sign_bias);
        }
    }

    pub(super) fn predict_vectors(&self, place: Place, size: BlockSize, reference: Reference) -> Predictions {
        let [nearest, near] = self.find_vectors(place, size, reference, None).map(|vector| {
            let has_eighths = self.frame.header.high_precision && vector.is_small();
            let vector = if has_eighths { vector } else { vector.without_eighths() };
            self.clamp_vector(vector, place, size, BEST_BORDER)
        });
        Predictions { nearest, near }
    }

    /// Predictions for a part of a block below 8x8, from the parts before it first.
    pub(super) fn predict_part(
        &self,
        place: Place,
        size: BlockSize,
        reference: Reference,
        part: usize,
        done: &[Vector; 4],
    ) -> Predictions {
        let found = self.find_vectors(place, size, reference, Some(part));
        let mut candidates = Candidates::default();
        match part {
            0 => {
                let [nearest, near] = found;
                return Predictions { nearest, near };
            }
            3 => [done[2], done[1], done[0]]
                .iter()
                .for_each(|&vector| candidates.add(vector)),
            _ => candidates.add(done[0]),
        }
        for &vector in &found {
            candidates.add(vector);
        }
        let [nearest, near] = candidates.vectors;
        Predictions { nearest, near }
    }

    /// Reads the difference to a prediction.
    pub(super) fn read_vector(&mut self, best: Vector) -> Vector {
        let high_precision = self.frame.header.high_precision && best.is_small();
        let probabilities = self.frame.probabilities;
        let joint = self.bits.tree(&VECTOR_JOINT_TREE, &probabilities.vector_joint);
        self.counts.vector_joint[joint] += 1;
        let (changes_row, changes_column) = (joint & 2 != 0, joint & 1 != 0);
        let mut read = |axis: usize, is_changed: bool, base: i16| {
            let difference = if is_changed {
                self.read_component(&probabilities.vector[axis], axis, high_precision)
            } else {
                0
            };
            let value = i32::from(base) + difference;
            if !(1 - VECTOR_LIMIT..VECTOR_LIMIT - 1).contains(&value) {
                self.fault.get_or_insert("VP9 motion vector");
            }
            value.clamp(-VECTOR_LIMIT, VECTOR_LIMIT) as i16
        };
        Vector {
            row: read(0, changes_row, best.row),
            column: read(1, changes_column, best.column),
        }
    }

    fn read_component(&mut self, probabilities: &VectorProbabilities, axis: usize, high_precision: bool) -> i32 {
        let bits = &mut self.bits;
        let counts: &mut VectorCounts = &mut self.counts.vector[axis];
        let is_negative = bits.bool(probabilities.sign);
        counts.sign[usize::from(is_negative)] += 1;
        let class = bits.tree(&VECTOR_CLASS_TREE, &probabilities.class);
        counts.class[class] += 1;
        // the eighth counts as set where it is not coded
        let magnitude = if class == 0 {
            let whole = usize::from(bits.bool(probabilities.class0_bit));
            counts.class0_bit[whole] += 1;
            let fraction = bits.tree(&VECTOR_FRACTION_TREE, &probabilities.class0_fraction[whole]);
            counts.class0_fraction[whole][fraction] += 1;
            let eighth = usize::from(!high_precision || bits.bool(probabilities.class0_high_precision));
            counts.class0_high_precision[eighth] += 1;
            whole << 3 | fraction << 1 | eighth
        } else {
            let mut whole = 0;
            for index in 0..class {
                let bit = usize::from(bits.bool(probabilities.bits[index]));
                counts.bits[index][bit] += 1;
                whole |= bit << index;
            }
            let fraction = bits.tree(&VECTOR_FRACTION_TREE, &probabilities.fraction);
            counts.fraction[fraction] += 1;
            let eighth = usize::from(!high_precision || bits.bool(probabilities.high_precision));
            counts.high_precision[eighth] += 1;
            (2 << (class + 2)) + (whole << 3 | fraction << 1 | eighth)
        } as i32
            + 1;
        if is_negative { -magnitude } else { magnitude }
    }
}
