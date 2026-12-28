//! Vectors of macroblocks and of their parts and how they are coded, RFC 6386 sections 16.3, 16.4 and 17.

use crate::{
    decoders::vp8::tables::{
        MODE_CONTEXTS, SPLIT_COUNTS, SPLIT_LAYOUTS, SPLIT_PROBS, SUB_VECTOR_PROBS, VECTOR_PROB_COUNT,
        VECTOR_UPDATE_PROBS,
    },
    encoders::{
        common::bool_coder::BoolEncoder,
        vp8::{
            reference::Vector,
            residual::LUMA_BLOCKS,
            tokens::{price, probability_of},
        },
    },
};

/// Vertical and horizontal.
pub type VectorProbabilities = [[u8; VECTOR_PROB_COUNT]; 2];

/// Vectors of the blocks of 4x4 samples.
pub type BlockVectors = [Vector; LUMA_BLOCKS];

/// A macroblock in quarters of a sample.
const MB_QUARTERS: i32 = 16 * 4;
const SHORT: i32 = 8;
const LONG_BITS: usize = 10;
/// Where the probabilities of both forms begin, behind those of the form and the sign.
const SHORT_NODES: usize = 2;
const LONG_NODES: usize = SHORT_NODES + SHORT as usize - 1;
/// The decision of the long form that is not written for values below 16.
const IMPLIED_BIT: usize = 3;
pub const LARGEST_DIFFERENCE: i32 = (1 << LONG_BITS) - 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Zero,
    Nearest,
    Near,
    New,
    Split,
}

/// What the macroblocks around offer, in quarters of a sample.
pub struct Candidates {
    pub best: Vector,
    pub nearest: Vector,
    pub near: Vector,
    probabilities: [u8; 4],
}

impl Candidates {
    /// `around` has the vectors above, to the left and above to the left and whether those macroblocks are split, none outside the picture
    /// and for intra macroblocks.
    pub fn find(
        around: [Option<(Vector, bool)>; 3],
        (column, row): (usize, usize),
        (columns, rows): (usize, usize),
    ) -> Self {
        const WEIGHTS: [usize; 3] = [2, 2, 1];
        let mut found = [[0; 2]; 4];
        let mut counts = [0; 4];
        let (mut last, mut splits) = (0, 0);
        for (vector, weight) in around.into_iter().zip(WEIGHTS) {
            let Some((vector, is_split)) = vector else { continue };
            splits += usize::from(is_split) * weight;
            if vector == [0; 2] {
                counts[0] += weight;
                continue;
            }
            if last == 0 || vector != found[last] {
                last += 1;
                found[last] = vector;
            }
            counts[last] += weight;
        }
        if counts[3] > 0 && found[3] == found[1] {
            counts[1] += 1;
        }
        counts[3] = splits;
        if counts[2] > counts[1] {
            counts.swap(1, 2);
            found.swap(1, 2);
        }
        if counts[1] >= counts[0] {
            found[0] = found[1];
        }
        let limit = |value: i32, position: usize, count: usize| {
            value.clamp(
                -(position as i32 + 1) * MB_QUARTERS,
                (count - position) as i32 * MB_QUARTERS,
            )
        };
        let [best, nearest, near, _] = found.map(|[y, x]| [limit(y, row, rows), limit(x, column, columns)]);
        Self {
            best,
            nearest,
            near,
            probabilities: std::array::from_fn(|index| MODE_CONTEXTS[counts[index]][index]),
        }
    }

    /// The cheapest way to write a vector of a whole macroblock.
    fn mode_of(&self, vector: Vector) -> Mode {
        if vector == [0; 2] {
            Mode::Zero
        } else if vector == self.nearest {
            Mode::Nearest
        } else if vector == self.near {
            Mode::Near
        } else {
            Mode::New
        }
    }

    pub fn is_codable(&self, vector: Vector) -> bool {
        (0..2).all(|axis| (vector[axis] - self.best[axis]).abs() <= LARGEST_DIFFERENCE)
    }

    fn write_mode(&self, mode: Mode, put: &mut impl FnMut(bool, u8)) {
        for (step, probability) in [Mode::Zero, Mode::Nearest, Mode::Near, Mode::New]
            .into_iter()
            .zip(self.probabilities)
        {
            put(mode != step, probability);
            if mode == step {
                return;
            }
        }
    }

    pub fn write(&self, vector: Vector, probabilities: &VectorProbabilities, put: &mut impl FnMut(bool, u8)) {
        let mode = self.mode_of(vector);
        self.write_mode(mode, put);
        if mode == Mode::New {
            write_difference(self.difference(vector), probabilities, put);
        }
    }

    pub fn difference(&self, vector: Vector) -> Vector {
        std::array::from_fn(|axis| vector[axis] - self.best[axis])
    }

    /// Prices of the modes, to be used for many vectors.
    pub fn prices(&self) -> ModePrices {
        ModePrices(
            [Mode::Zero, Mode::Nearest, Mode::Near, Mode::New, Mode::Split].map(|mode| {
                let mut bits = 0.0;
                self.write_mode(mode, &mut |bit, probability| bits += price(probability, bit));
                bits
            }),
        )
    }

    pub fn bits(&self, vector: Vector, modes: &ModePrices, book: &VectorBook) -> f32 {
        let mode = self.mode_of(vector);
        let new = if mode == Mode::New {
            book.bits(self.difference(vector))
        } else {
            0.0
        };
        modes.0[mode as usize] + new
    }

    /// The vectors of a split macroblock; `around` has those of the blocks above and to the left.
    pub fn write_split(
        &self,
        split: &Split,
        around: [&BlockVectors; 2],
        probabilities: &VectorProbabilities,
        put: &mut impl FnMut(bool, u8),
    ) {
        self.write_mode(Mode::Split, put);
        split.write_layout(put);
        for part in 0..SPLIT_COUNTS[split.layout] {
            let (vector, [left, above]) = split.part(part, around);
            let mode = SubMode::of(vector, [left, above]);
            mode.write(context(left, above), put);
            if mode == SubMode::New {
                write_difference(self.difference(vector), probabilities, put);
            }
        }
    }

    pub fn split_bits(&self, split: &Split, around: [&BlockVectors; 2], modes: &ModePrices, book: &VectorBook) -> f32 {
        let mut bits = modes.0[Mode::Split as usize];
        let mut add = |bit, probability| bits += price(probability, bit);
        split.write_layout(&mut add);
        let mut news = 0.0;
        for part in 0..SPLIT_COUNTS[split.layout] {
            let (vector, [left, above]) = split.part(part, around);
            let mode = SubMode::of(vector, [left, above]);
            mode.write(context(left, above), &mut add);
            if mode == SubMode::New {
                news += book.bits(self.difference(vector));
            }
        }
        bits + news
    }
}

pub struct ModePrices([f32; 5]);

/// A macroblock whose parts have vectors of their own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Split {
    /// Index into [`SPLIT_LAYOUTS`].
    pub layout: usize,
    pub vectors: BlockVectors,
}

pub const HALVES_ABOVE_EACH_OTHER: usize = 0;
pub const HALVES_SIDE_BY_SIDE: usize = 1;
pub const QUARTERS: usize = 2;

impl Split {
    /// From the vectors of the four quarters.
    pub fn of_quarters(layout: usize, quarters: [Vector; 4]) -> Self {
        Self {
            layout,
            vectors: std::array::from_fn(|index| quarters[index / 8 * 2 + index % 4 / 2]),
        }
    }

    fn write_layout(&self, put: &mut impl FnMut(bool, u8)) {
        let [is_larger, is_half, is_side_by_side] = SPLIT_PROBS;
        put(self.layout <= QUARTERS, is_larger);
        if self.layout <= QUARTERS {
            put(self.layout < QUARTERS, is_half);
        }
        if self.layout < QUARTERS {
            put(self.layout == HALVES_SIDE_BY_SIDE, is_side_by_side);
        }
    }

    /// The vector of a part and those to the left of its first block and above it.
    fn part(&self, part: u8, [above, left]: [&BlockVectors; 2]) -> (Vector, [Vector; 2]) {
        let layout = &SPLIT_LAYOUTS[self.layout];
        let first = layout.iter().position(|&of_block| of_block == part).unwrap_or(0);
        let left = if first.is_multiple_of(4) {
            left[first + 3]
        } else {
            self.vectors[first - 1]
        };
        let above = if first < 4 {
            above[first + 12]
        } else {
            self.vectors[first - 4]
        };
        (self.vectors[first], [left, above])
    }
}

/// Where the vector of a part comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SubMode {
    Left,
    Above,
    Zero,
    New,
}

impl SubMode {
    fn of(vector: Vector, [left, above]: [Vector; 2]) -> Self {
        if vector == left {
            Self::Left
        } else if vector == above {
            Self::Above
        } else if vector == [0; 2] {
            Self::Zero
        } else {
            Self::New
        }
    }

    fn write(self, probabilities: [u8; 3], put: &mut impl FnMut(bool, u8)) {
        for (step, probability) in [Self::Left, Self::Above, Self::Zero].into_iter().zip(probabilities) {
            put(self != step, probability);
            if self == step {
                return;
            }
        }
    }
}

fn context(left: Vector, above: Vector) -> [u8; 3] {
    let is_zero = |vector: Vector| vector == [0; 2];
    SUB_VECTOR_PROBS[if left == above {
        3 + usize::from(is_zero(above))
    } else if is_zero(above) {
        2
    } else {
        usize::from(is_zero(left))
    }]
}

fn write_difference(difference: Vector, probabilities: &VectorProbabilities, put: &mut impl FnMut(bool, u8)) {
    for (value, probabilities) in difference.into_iter().zip(probabilities) {
        walk_component(value, &mut |bit, node| put(bit, probabilities[node]));
    }
}

/// The decisions of one part of a vector, with the numbers of their probabilities.
fn walk_component(value: i32, put: &mut impl FnMut(bool, usize)) {
    let magnitude = value.abs();
    put(magnitude >= SHORT, 0);
    let bit = |index: usize| magnitude >> index & 1 != 0;
    if magnitude < SHORT {
        let (high, middle) = (usize::from(bit(2)), usize::from(bit(1)));
        put(bit(2), SHORT_NODES);
        put(bit(1), SHORT_NODES + 1 + 3 * high);
        put(bit(0), SHORT_NODES + 2 + 3 * high + middle);
    } else {
        for index in (0..IMPLIED_BIT).chain((IMPLIED_BIT + 1..LONG_BITS).rev()) {
            put(bit(index), LONG_NODES + index);
        }
        if magnitude >= 2 * SHORT {
            put(bit(IMPLIED_BIT), LONG_NODES + IMPLIED_BIT);
        }
    }
    if magnitude != 0 {
        put(value < 0, 1);
    }
}

/// Bits of every difference between vectors.
pub struct VectorBook([Vec<f32>; 2]);

impl VectorBook {
    pub fn new(probabilities: &VectorProbabilities) -> Self {
        Self(probabilities.each_ref().map(|probabilities| {
            (-LARGEST_DIFFERENCE..=LARGEST_DIFFERENCE)
                .map(|value| {
                    let mut bits = 0.0;
                    walk_component(value, &mut |bit, node| bits += price(probabilities[node], bit));
                    bits
                })
                .collect()
        }))
    }

    pub fn bits(&self, difference: Vector) -> f32 {
        let parts = self.0.iter().zip(difference);
        parts
            .map(|(bits, value)| bits[(value + LARGEST_DIFFERENCE) as usize])
            .sum()
    }
}

/// How often every decision about vectors went each way.
#[derive(Default)]
pub struct VectorCounts([[[u32; 2]; VECTOR_PROB_COUNT]; 2]);

impl VectorCounts {
    fn add(&mut self, difference: Vector) {
        for (value, counts) in difference.into_iter().zip(&mut self.0) {
            walk_component(value, &mut |bit, node| counts[node][usize::from(bit)] += 1);
        }
    }

    pub fn add_whole(&mut self, candidates: &Candidates, vector: Vector) {
        if candidates.mode_of(vector) == Mode::New {
            self.add(candidates.difference(vector));
        }
    }

    pub fn add_split(&mut self, candidates: &Candidates, split: &Split, around: [&BlockVectors; 2]) {
        for part in 0..SPLIT_COUNTS[split.layout] {
            let (vector, around) = split.part(part, around);
            if SubMode::of(vector, around) == SubMode::New {
                self.add(candidates.difference(vector));
            }
        }
    }

    /// Writes the updates that save more bits than they cost and takes them over.
    pub fn update(&self, out: &mut BoolEncoder, probabilities: &mut VectorProbabilities) {
        const VALUE_BITS: u32 = 7;
        let probabilities = probabilities.as_flattened_mut().iter_mut();
        let counts = self.0.as_flattened().iter().zip(VECTOR_UPDATE_PROBS.as_flattened());
        for (probability, (counts, &update)) in probabilities.zip(counts) {
            // the lowest bit is not written, and zero stands for one
            let written = probability_of(*counts) >> 1;
            let wanted = (written << 1).max(1);
            let bits = |p: u8| counts[0] as f32 * price(p, false) + counts[1] as f32 * price(p, true);
            let extra = VALUE_BITS as f32 + price(update, true) - price(update, false);
            let is_better = bits(*probability) - bits(wanted) > extra;
            out.put(is_better, update);
            if is_better {
                out.literal(u32::from(written), VALUE_BITS);
                *probability = wanted;
            }
        }
    }
}
