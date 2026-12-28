//! Motion vectors and how they are predicted, clause 8.4.1.

use super::{
    canvas::{Canvas, Differences, Info, Kind, LARGEST_DIFFERENCE},
    neighbours::Side,
    partitions::{PARTS_B, PARTS_P, Partition, Size, Split, parts, quarters_of},
    slice::SliceDecoder,
};
use crate::decoders::h264::{
    entropy::Entropy,
    fault::{Fault, Result},
    picture::{Band, Motion, NO_PICTURE, Sample, UNUSED, Vector},
};

/// Columns of a grid: the left neighbours, four blocks, the neighbours up and to the right, and two to make it a power
/// of two.
const COLUMNS: usize = 8;
/// The upper neighbours and four rows of blocks.
const CELLS: usize = 5 * COLUMNS;
/// Index of a reference of a block that is not available.
const ABSENT: i8 = -2;

/// Places of the neighbours that [`Grid::around`] tells.
const LEFT: usize = 0;
const ABOVE: usize = 1;
const RIGHT: usize = 2;

const fn cell(x: usize, y: usize) -> usize {
    (y + 1) * COLUMNS + x + 1
}

/// Motion of one list in and around a macroblock, in its own units, blocks of 4x4 samples row by row.
#[derive(Clone)]
pub(super) struct Grid {
    pub(super) references: [i8; CELLS],
    pub(super) vectors: [Vector; CELLS],
    /// Up and to the left of the first block of every row.
    corners: [(i8, Vector); 4],
    /// Lengths of the differences, for the contexts of CABAC.
    differences: [[u8; 2]; CELLS],
}

impl Grid {
    pub(super) const fn new() -> Self {
        Self {
            references: [ABSENT; CELLS],
            vectors: [Vector::new(0, 0); CELLS],
            corners: [(ABSENT, Vector::new(0, 0)); 4],
            differences: [[0; 2]; CELLS],
        }
    }

    #[inline(always)]
    pub(super) fn fill(&mut self, (x, y): Size, (width, height): Size, reference: i8, vector: Vector) {
        for row in y..y + height {
            let start = cell(x, row);
            self.references[start..start + width].fill(reference);
            self.vectors[start..start + width].fill(vector);
        }
    }

    fn at(&self, cell: usize) -> (i8, Vector) {
        (self.references[cell], self.vectors[cell])
    }

    /// The left, the upper and the upper right neighbour of a partition, clause 8.4.1.3.2.
    #[inline(always)]
    fn around(&self, (x, y): Size, width: usize) -> [(i8, Vector); 3] {
        let here = cell(x, y);
        let mut right = self.at(here - COLUMNS + width);
        if right.0 == ABSENT {
            right = if x == 0 {
                self.corners[y]
            } else {
                self.at(here - COLUMNS - 1)
            };
        }
        [self.at(here - 1), self.at(here - COLUMNS), right]
    }

    /// Clause 8.4.1.3.1.
    #[inline(always)]
    fn median(around: [(i8, Vector); 3], reference: i8) -> Vector {
        let [left, above, right] = around;
        if above.0 == ABSENT && right.0 == ABSENT && left.0 != ABSENT {
            return left.1;
        }
        let is_same = around.map(|(other, _)| other == reference);
        match is_same {
            [true, false, false] => left.1,
            [false, true, false] => above.1,
            [false, false, true] => right.1,
            _ => Vector::new(
                middle(left.1.x, above.1.x, right.1.x),
                middle(left.1.y, above.1.y, right.1.y),
            ),
        }
    }
}

#[inline(always)]
fn middle(a: i16, b: i16, c: i16) -> i16 {
    a.min(b).max(a.max(b).min(c))
}

/// Motion of a macroblock of this band or of the one above, where all neighbours lie.
#[inline(always)]
fn motion_at<'a, S>(band: &'a Band<S>, canvas: &'a Canvas<S>, band_index: usize, index: usize) -> &'a Motion {
    let count = band.motion.len();
    let first = band_index * count;
    if let Some(index) = index.checked_sub(first) {
        return &band.motion[index];
    }
    let above = band_index.checked_sub(1).and_then(|above| canvas.bands[above].as_ref());
    above
        .and_then(|band| band.motion.get(index + count - first))
        .unwrap_or(&Motion::INTRA)
}

impl<S: Sample, E: Entropy> SliceDecoder<'_, S, E> {
    /// Motion of a block next to the macroblock, in the units of this one.
    #[inline(always)]
    fn neighbour(&self, list: usize, index: usize, row: usize, column: usize) -> (i8, Vector) {
        if index == self.canvas.infos.len() - 1 {
            return (ABSENT, Vector::default());
        }
        let motion = motion_at(&self.band, self.canvas, self.band_index, index);
        let reference = motion.indices[list][row / 2 * 2 + column / 2];
        let vector = motion.vectors[list][row * 4 + column];
        if reference < 0 {
            return (UNUSED, Vector::default());
        }
        match (self.place.is_field, motion.is_field) {
            (true, false) => (reference * 2, Vector::new(vector.x, halved(vector.y))),
            (false, true) => (reference / 2, Vector::new(vector.x, vector.y.wrapping_mul(2))),
            _ => (reference, vector),
        }
    }

    /// Looks up all neighbours, before anything of the macroblock itself is known. Without samples only the indices that
    /// direct prediction takes from them matter, as a reference picture may be missing.
    pub(super) fn load_motion(&mut self, lists: usize) {
        if !(self.slice.has_samples || self.is_b && self.slice.header.direct_spatial) {
            return;
        }
        if !self.place.is_paired {
            return self.load_motion_of_singles(lists);
        }
        for list in 0..lists {
            let near = self.near;
            let mut left = [(ABSENT, Vector::default()); 4];
            let mut above = left;
            for (entry, side) in left.iter_mut().zip(near.left) {
                *entry = self.neighbour(list, side.macroblock, side.row, 3);
            }
            for (column, entry) in above.iter_mut().enumerate() {
                *entry = self.neighbour(list, near.above, 3, column);
            }
            let mut corners = [(ABSENT, Vector::default()); 4];
            for (entry, side) in corners.iter_mut().zip(near.corners) {
                *entry = self.neighbour(list, side.macroblock, side.row, 3);
            }
            let right = self.neighbour(list, near.above_right, 3, 0);
            let grid = &mut self.grids[list];
            grid.corners = corners;
            for (column, entry) in above.into_iter().enumerate() {
                (grid.references[column + 1], grid.vectors[column + 1]) = entry;
            }
            (grid.references[5], grid.vectors[5]) = right;
            for (row, entry) in left.into_iter().enumerate() {
                let start = cell(0, row) - 1;
                (grid.references[start], grid.vectors[start]) = entry;
                grid.references[start + 1..start + 6].fill(ABSENT);
            }
        }
    }

    /// The same where all macroblocks count in the same units.
    fn load_motion_of_singles(&mut self, lists: usize) {
        let (near, has_samples) = (self.near, self.slice.has_samples);
        let absent = self.canvas.infos.len() - 1;
        let find = |index: usize| (index != absent).then(|| motion_at(&self.band, self.canvas, self.band_index, index));
        let [left, above, right, corner] = [
            near.left[0].macroblock,
            near.above,
            near.above_right,
            near.corners[0].macroblock,
        ]
        .map(find);
        for (list, grid) in self.grids.iter_mut().enumerate().take(lists) {
            const NOTHING: (i8, Vector) = (ABSENT, Vector::new(0, 0));
            let entry = |motion: Option<&Motion>, row: usize, column: usize| {
                motion.map_or(NOTHING, |motion| {
                    let quarter = row / 2 * 2 + column / 2;
                    (motion.indices[list][quarter], motion.vectors[list][row * 4 + column])
                })
            };
            let mut put = |cell: usize, (reference, vector): (i8, Vector)| {
                grid.references[cell] = reference;
                grid.vectors[cell] = vector;
            };
            put(5, entry(right, 3, 0));
            if !has_samples {
                // direct prediction looks at the neighbours of the whole macroblock
                put(1, entry(above, 3, 0));
                put(cell(0, 0) - 1, entry(left, 0, 3));
                grid.corners[0] = entry(corner, 3, 3);
                continue;
            }
            for column in 0..4 {
                put(column + 1, entry(above, 3, column));
            }
            let lefts: [_; 4] = std::array::from_fn(|row| entry(left, row, 3));
            for (row, entry) in lefts.into_iter().enumerate() {
                put(cell(0, row) - 1, entry);
            }
            for row in 0..4 {
                grid.references[cell(0, row)..cell(5, row)].fill(ABSENT);
            }
            grid.corners = [entry(corner, 3, 3), lefts[0], lefts[1], lefts[2]];
        }
    }

    /// Lengths of the neighbours' differences, for CABAC only.
    pub(super) fn load_differences(&mut self, lists: usize) {
        for list in 0..lists {
            let grid = &mut self.grids[list].differences;
            *grid = [[0; 2]; CELLS];
            let above = &self.canvas.differences[self.near.above][list];
            grid[1..5].copy_from_slice(&above[..4]);
            let is_above_field = self.canvas.infos[self.near.above].is_field;
            for entry in &mut grid[1..5] {
                entry[1] = in_own_units(entry[1], self.place.is_field, is_above_field);
            }
            for (row, side) in self.near.left.iter().enumerate() {
                let [x, y] = self.canvas.differences[side.macroblock][list][4 + side.row];
                let is_left_field = self.canvas.infos[side.macroblock].is_field;
                grid[cell(0, row) - 1] = [x, in_own_units(y, self.place.is_field, is_left_field)];
            }
        }
    }

    pub(super) fn differences(&self) -> Differences {
        let edges = |grid: &Grid| {
            let lower = [0, 1, 2, 3].map(|x| grid.differences[cell(x, 3)]);
            let right = [0, 1, 2, 3].map(|y| grid.differences[cell(3, y)]);
            let mut edges = [[0; 2]; 8];
            edges[..4].copy_from_slice(&lower);
            edges[4..].copy_from_slice(&right);
            edges
        };
        [edges(&self.grids[0]), edges(&self.grids[1])]
    }

    /// Clause 8.4.1.1.
    pub(super) fn skipped_vector(&self) -> Vector {
        let around = self.grids[0].around((0, 0), 4);
        let [left, above, _] = around;
        let zero = (0, Vector::default());
        if left.0 == ABSENT || above.0 == ABSENT || left == zero || above == zero {
            return Vector::default();
        }
        Grid::median(around, 0)
    }

    /// Clause 8.4.1.3 for the whole macroblock.
    pub(super) fn predict_whole(&self, list: usize, reference: i8) -> Vector {
        Grid::median(self.grids[list].around((0, 0), 4), reference)
    }

    /// The least index of the neighbours, for direct prediction, clause 8.4.1.2.2.
    pub(super) fn least_reference(&self, list: usize) -> i8 {
        let known = self.grids[list].around((0, 0), 4).map(|(reference, _)| reference);
        known
            .into_iter()
            .filter(|&reference| reference >= 0)
            .min()
            .unwrap_or(UNUSED)
    }

    /// Reads the difference to the prediction and stores the vector. `nearest` tells which of the neighbours around the
    /// partition it most likely moves with.
    #[inline(always)]
    fn read_vector(&mut self, list: usize, place: Size, size: Size, reference: i8, nearest: Option<usize>) {
        let here = cell(place.0, place.1);
        let sums = if E::IS_ARITHMETIC {
            let grid = &self.grids[list].differences;
            let (left, above) = (grid[here - 1], grid[here - COLUMNS]);
            [0, 1].map(|index| u32::from(left[index]) + u32::from(above[index]))
        } else {
            [0; 2]
        };
        let x = self.entropy.difference(false, sums[0]);
        let y = self.entropy.difference(true, sums[1]);
        self.is_far |= x.unsigned_abs().max(y.unsigned_abs()) > 1 << 15;
        if E::IS_ARITHMETIC {
            let lengths = [x, y].map(|value| value.unsigned_abs().min(LARGEST_DIFFERENCE) as u8);
            for row in 0..size.1 {
                let start = here + row * COLUMNS;
                self.grids[list].differences[start..start + size.0].fill(lengths);
            }
        }
        if !self.slice.has_samples {
            return;
        }
        let around = self.grids[list].around(place, size.0);
        let predicted = match nearest.map(|nearest| around[nearest]) {
            Some((other, vector)) if other == reference => vector,
            _ => Grid::median(around, reference),
        };
        let vector = Vector::new(predicted.x.wrapping_add(x as i16), predicted.y.wrapping_add(y as i16));
        self.grids[list].fill(place, size, reference, vector);
    }

    /// Macroblocks with one or two partitions, clause 7.3.5.1.
    pub(super) fn read_partitions(&mut self, partition: Partition) -> Result<()> {
        let (places, size, count) = parts(partition.split, 4);
        let mut references = [[UNUSED; 4]; 2];
        let lists = self.lists();
        for list in 0..lists {
            for index in 0..count {
                if partition.lists[index] >> list & 1 == 0 {
                    continue;
                }
                let reference = self.read_reference(list, places[index], references[list])?;
                for quarter in quarters_of(places[index], size) {
                    references[list][quarter] = reference;
                }
            }
        }
        for list in 0..lists {
            for index in 0..count {
                let place = places[index];
                if partition.lists[index] >> list & 1 == 0 {
                    self.grids[list].fill(place, size, UNUSED, Vector::default());
                    continue;
                }
                let reference = references[list][place.1 / 2 * 2 + place.0 / 2];
                let nearest = match (partition.split, index) {
                    (Split::Rows, 0) => Some(ABOVE),
                    (Split::Rows, _) | (Split::Columns, 0) => Some(LEFT),
                    (Split::Columns, _) => Some(RIGHT),
                    _ => None,
                };
                self.read_vector(list, place, size, reference, nearest);
            }
        }
        self.references = references;
        Ok(())
    }

    /// `ref_idx_l0` or `ref_idx_l1`. `known` are those of the macroblock that are read already.
    fn read_reference(&mut self, list: usize, (x, y): Size, known: [i8; 4]) -> Result<i8> {
        let count = self.reference_counts[list];
        if count == 1 {
            return Ok(0);
        }
        let context = if E::IS_ARITHMETIC {
            let (column, row) = (x / 2, y / 2);
            let left = if column > 0 {
                known[row * 2] > 0
            } else {
                self.is_coded_reference(list, self.near.left[y], 1)
            };
            let above = if row > 0 {
                known[column] > 0
            } else {
                let side = Side {
                    macroblock: self.near.above,
                    row: 3,
                };
                self.is_coded_reference(list, side, column)
            };
            usize::from(left) + 2 * usize::from(above)
        } else {
            0
        };
        Ok(self.entropy.reference(count, context)? as i8)
    }

    /// Whether a neighbour has an index above zero that was coded, clause 9.3.3.1.1.6.
    fn is_coded_reference(&self, list: usize, side: Side, column: usize) -> bool {
        let info = &self.canvas.infos[side.macroblock];
        let quarter = side.row / 2 * 2 + column;
        if info.kind == Kind::Absent || info.direct >> quarter & 1 != 0 {
            return false;
        }
        let motion = motion_at(&self.band, self.canvas, self.band_index, side.macroblock);
        let reference = motion.indices[list][quarter];
        let counts_twice = info.is_field && !self.place.is_field;
        reference > i8::from(counts_twice)
    }

    /// Macroblocks in four parts, clause 7.3.5.2. Returns whether all parts are at least 8x8 blocks.
    pub(super) fn read_quarters(&mut self, info: &mut Info, is_b: bool, has_references: bool) -> Result<bool> {
        const WRONG: Fault = Fault::Invalid("H.264 type of a part of a macroblock");
        // `None` for parts whose motion follows from neighbours
        let mut types = [None; 4];
        for (quarter, kind) in types.iter_mut().enumerate() {
            let number = self.entropy.part_type(is_b)? as usize;
            *kind = if !is_b {
                Some(*PARTS_P.get(number).ok_or(WRONG)?)
            } else if number == 0 {
                info.direct |= 1 << quarter;
                None
            } else {
                Some(*PARTS_B.get(number - 1).ok_or(WRONG)?)
            };
        }
        let mut references = [[UNUSED; 4]; 2];
        let direct = types.iter().any(Option::is_none).then(|| self.direct_motion());
        for (list, references) in references.iter_mut().enumerate() {
            for (quarter, kind) in types.iter().enumerate() {
                if kind.is_some_and(|kind| kind.lists[0] >> list & 1 != 0) {
                    references[quarter] = if has_references {
                        self.read_reference(list, (quarter % 2 * 2, quarter / 2 * 2), *references)?
                    } else {
                        0
                    };
                }
            }
        }
        for list in 0..self.lists() {
            for (quarter, kind) in types.iter().enumerate() {
                let corner = (quarter % 2 * 2, quarter / 2 * 2);
                let Some(kind) = kind else {
                    if let Some(direct) = &direct {
                        for block in 0..4 {
                            let (x, y) = (corner.0 + block % 2, corner.1 + block / 2);
                            let vector = direct.vectors[list][y * 4 + x];
                            self.grids[list].fill((x, y), (1, 1), direct.indices[list][quarter], vector);
                        }
                    }
                    continue;
                };
                let (places, size, count) = parts(kind.split, 2);
                if kind.lists[0] >> list & 1 == 0 {
                    self.grids[list].fill(corner, (2, 2), UNUSED, Vector::default());
                    continue;
                }
                let reference = references[list][quarter];
                for place in places.into_iter().take(count) {
                    let place = (corner.0 + place.0, corner.1 + place.1);
                    self.read_vector(list, place, size, reference, None);
                }
            }
        }
        if let Some(direct) = &direct {
            for list in 0..2 {
                for quarter in (0..4).filter(|&quarter| types[quarter].is_none()) {
                    references[list][quarter] = direct.indices[list][quarter];
                }
            }
        }
        self.references = references;
        let allows_large = types.iter().all(|kind| match kind {
            Some(kind) => kind.split == Split::None,
            None => self.slice.set.sequence.direct_8x8,
        });
        self.is_split_finely = !allows_large;
        Ok(allows_large)
    }

    /// Keeps the motion of the macroblock for its neighbours, the filter and later pictures.
    pub(super) fn store_motion(&mut self) {
        let mut pictures = [[NO_PICTURE; 4]; 2];
        for (list, pictures) in pictures.iter_mut().enumerate().take(self.lists()) {
            for (picture, &reference) in pictures.iter_mut().zip(&self.references[list]) {
                if reference >= 0 {
                    *picture = self.reference(list, reference).key;
                }
            }
        }
        let at = self.motion_index();
        if !self.slice.has_samples {
            let motion = &mut self.band.motion[at];
            motion.is_field = self.place.is_field;
            motion.indices = self.references;
            motion.pictures = pictures;
            return;
        }
        let mut motion = Motion {
            is_field: self.place.is_field,
            indices: self.references,
            pictures,
            ..Motion::INTRA
        };
        let mut differences = 0;
        for list in 0..self.lists() {
            let first = self.grids[list].vectors[cell(0, 0)].bits();
            for (row, vectors) in motion.vectors[list].as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let start = cell(0, row);
                if let Some(from) = self.grids[list].vectors[start..].first_chunk::<4>() {
                    *vectors = *from;
                    differences = from
                        .iter()
                        .fold(differences, |all, vector| all | (vector.bits() ^ first));
                }
            }
        }
        motion.is_whole = differences == 0 && motion.has_one_reference();
        self.band.motion[at] = motion;
    }
}

/// Half of a vertical distance, equations 8-193 and 8-217.
#[inline(always)]
pub(super) const fn halved(distance: i16) -> i16 {
    distance / 2
}

fn in_own_units(length: u8, is_field: bool, is_neighbour_field: bool) -> u8 {
    match (is_field, is_neighbour_field) {
        (true, false) => length / 2,
        (false, true) => length.saturating_mul(2),
        _ => length,
    }
}
