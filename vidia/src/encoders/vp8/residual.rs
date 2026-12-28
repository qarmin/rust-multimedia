//! What a macroblock adds to its prediction: from samples to levels and back.

use crate::{
    decoders::vp8::{
        rebuilding::{add_inverse_dct, inverse_walsh_hadamard},
        tables::{AC_QUANT, DC_QUANT, ZIGZAG},
    },
    encoders::vp8::{
        canvas::Square,
        reference::{Luma, MB},
        tokens::{Book, Kind, Levels},
        transform,
    },
};

pub const LUMA_BLOCKS: usize = 16;
pub const CHROMA_BLOCKS: usize = 8;
const SECOND_LUMA: usize = 8;
/// Squared errors of coefficients against those of samples.
const PLAIN: f32 = 4.0;
const SECOND: f32 = 16.0;

pub type Chroma = Square<{ MB / 2 }>;

/// Whether the blocks along one edge of a macroblock had tokens: four of luma, two each of U and V, the second transform.
#[derive(Clone, Copy, Default)]
pub struct Edge([bool; 9]);

impl Edge {
    /// After a macroblock without tokens.
    pub fn clear(&mut self, has_second_luma: bool) {
        let second = self.0[SECOND_LUMA] && !has_second_luma;
        self.0 = [false; 9];
        self.0[SECOND_LUMA] = second;
    }
}

/// The edges above and to the left of a macroblock.
#[derive(Clone, Copy)]
pub struct Around {
    pub above: Edge,
    pub left: Edge,
}

impl Around {
    fn context(&self, (_, column, row): Position) -> usize {
        usize::from(self.above.0[column]) + usize::from(self.left.0[row])
    }

    fn set(&mut self, (_, column, row): Position, is_coded: bool) {
        (self.above.0[column], self.left.0[row]) = (is_coded, is_coded);
    }
}

/// Kind of a block and its places in the edges above and to the left.
type Position = (Kind, usize, usize);

const SECOND_POSITION: Position = (Kind::SecondLuma, SECOND_LUMA, SECOND_LUMA);

const fn luma_position(index: usize, kind: Kind) -> Position {
    (kind, index % 4, index / 4)
}

const fn chroma_position(index: usize) -> Position {
    let plane = index / 4;
    (Kind::Chroma, 4 + plane * 2 + index % 2, 4 + plane * 2 + index / 2 % 2)
}

pub struct Steps {
    pub luma: [i32; 2],
    second_luma: [i32; 2],
    chroma: [i32; 2],
}

impl Steps {
    pub fn new(index: usize) -> Self {
        const SMALLEST_SECOND_AC: i32 = 8;
        const LARGEST_CHROMA_DC: i32 = 132;
        let (dc, ac) = (i32::from(DC_QUANT[index]), i32::from(AC_QUANT[index]));
        Self {
            luma: [dc, ac],
            second_luma: [dc * 2, (ac * 155 / 100).max(SMALLEST_SECOND_AC)],
            chroma: [dc.min(LARGEST_CHROMA_DC), ac],
        }
    }
}

/// The quantiser index with about the step of the quantiser of H.264 at `qp`.
pub fn index_of_qp(qp: f64) -> usize {
    // coefficients are twice those of an orthonormal transform
    let step = 2.0 * 0.625 * (qp / 6.0).exp2();
    AC_QUANT
        .partition_point(|&ac| f64::from(ac) < step)
        .min(AC_QUANT.len() - 1)
}

pub struct Residual {
    /// None when every block of luma has its own DC coefficient.
    pub second_luma: Option<Levels>,
    pub luma: [Levels; LUMA_BLOCKS],
    pub chroma: [Levels; CHROMA_BLOCKS],
}

impl Residual {
    /// Goes through the blocks in the order of the stream; `code` returns whether a block has tokens besides the end.
    pub fn visit(&self, around: &mut Around, mut code: impl FnMut(&Levels, Kind, usize) -> bool) {
        let mut visit = |levels: &Levels, position: Position| {
            let is_coded = code(levels, position.0, around.context(position));
            around.set(position, is_coded);
        };
        let kind = if let Some(levels) = &self.second_luma {
            visit(levels, SECOND_POSITION);
            Kind::LumaWithoutDc
        } else {
            Kind::Luma
        };
        for (index, levels) in self.luma.iter().enumerate() {
            visit(levels, luma_position(index, kind));
        }
        for (index, levels) in self.chroma.iter().enumerate() {
            visit(levels, chroma_position(index));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.luma
            .iter()
            .chain(&self.chroma)
            .chain(&self.second_luma)
            .all(|levels| *levels == [0; 16])
    }

    /// Adds luma to its prediction.
    pub fn add_luma(&self, steps: &Steps, luma: &mut Luma) {
        let second = self.second_luma.as_ref().map(|levels| {
            let mut sums = [0; 16];
            scale(levels, steps.second_luma, &mut sums);
            inverse_walsh_hadamard(&sums)
        });
        for (index, levels) in self.luma.iter().enumerate() {
            let first = second.map(|second| second[index]);
            add_block(levels, steps.luma, first, luma, (index % 4 * 4, index / 4 * 4));
        }
    }

    pub fn add_chroma(&self, steps: &Steps, chroma: &mut [Chroma; 2]) {
        for (index, levels) in self.chroma.iter().enumerate() {
            let at = (index % 2 * 4, index / 2 % 2 * 4);
            add_block(levels, steps.chroma, None, &mut chroma[index / 4], at);
        }
    }
}

fn scale(levels: &Levels, [dc, ac]: [i32; 2], out: &mut [i32; 16]) {
    for (index, (&level, &place)) in levels.iter().zip(&ZIGZAG).enumerate() {
        out[usize::from(place)] = level * if index == 0 { dc } else { ac };
    }
}

/// `first` is the DC coefficient when it comes from the second transform.
fn add_block<const N: usize>(
    levels: &Levels,
    steps: [i32; 2],
    first: Option<i32>,
    samples: &mut Square<N>,
    (x, y): (usize, usize),
) {
    if first.unwrap_or(0) == 0 && *levels == [0; 16] {
        return;
    }
    let mut coefficients = [0; 16];
    scale(levels, steps, &mut coefficients);
    if let Some(first) = first {
        coefficients[0] = first;
    }
    add_inverse_dct(&coefficients, samples.as_flattened_mut(), y * N + x, N);
}

fn scanned(block: &[f32; 16]) -> [f32; 16] {
    ZIGZAG.map(|index| block[usize::from(index)])
}

/// The transformed differences of a 4x4 block.
fn transformed<const N: usize>(source: &Square<N>, prediction: &Square<N>, (x, y): (usize, usize)) -> [f32; 16] {
    transform::cosine(&std::array::from_fn(|index| {
        let (x, y) = (x + index % 4, y + index / 4);
        f32::from(source[y][x]) - f32::from(prediction[y][x])
    }))
}

fn energy(coefficients: &[[f32; 16]]) -> f32 {
    let squares = coefficients.as_flattened().iter().map(|&value| value * value);
    squares.sum::<f32>() / PLAIN
}

/// Levels with what they cost, and the squared error without them.
pub struct Coded<T> {
    pub levels: T,
    pub cost: f32,
    pub error: f32,
}

/// Chooses levels by rate and distortion.
pub struct Quantizer {
    pub book: Book,
    pub steps: Steps,
    /// Squared error of samples that a bit is worth.
    pub lambda: f32,
}

impl Quantizer {
    fn choose(&self, values: &[f32; 16], position: Position, around: &mut Around, steps: [i32; 2]) -> (Levels, f32) {
        let scale = if position.0 == Kind::SecondLuma { SECOND } else { PLAIN };
        let context = around.context(position);
        let (levels, cost) = self
            .book
            .choose(&scanned(values), steps, position.0, context, self.lambda * scale);
        around.set(position, levels != [0; 16]);
        (levels, cost / scale)
    }

    /// Luma of a macroblock with the second transform.
    pub fn luma(&self, source: &Luma, prediction: &Luma, mut around: Around) -> Coded<(Levels, [Levels; LUMA_BLOCKS])> {
        let coefficients: [[f32; 16]; LUMA_BLOCKS] =
            std::array::from_fn(|index| transformed(source, prediction, (index % 4 * 4, index / 4 * 4)));
        let sums = transform::walsh_hadamard(&coefficients.map(|block| block[0]));
        let (second, mut cost) = self.choose(&sums, SECOND_POSITION, &mut around, self.steps.second_luma);
        let levels = std::array::from_fn(|index| {
            let position = luma_position(index, Kind::LumaWithoutDc);
            let (levels, more) = self.choose(&coefficients[index], position, &mut around, self.steps.luma);
            cost += more;
            levels
        });
        Coded {
            levels: (second, levels),
            cost,
            error: energy(&coefficients),
        }
    }

    /// Luma of a macroblock whose blocks keep their DC coefficients.
    pub fn split_luma(&self, source: &Luma, prediction: &Luma, mut around: Around) -> Coded<[Levels; LUMA_BLOCKS]> {
        let coefficients: [[f32; 16]; LUMA_BLOCKS] =
            std::array::from_fn(|index| transformed(source, prediction, (index % 4 * 4, index / 4 * 4)));
        let mut cost = 0.0;
        let levels = std::array::from_fn(|index| {
            let position = luma_position(index, Kind::Luma);
            let (levels, more) = self.choose(&coefficients[index], position, &mut around, self.steps.luma);
            cost += more;
            levels
        });
        Coded {
            levels,
            cost,
            error: energy(&coefficients),
        }
    }

    pub fn chroma(
        &self,
        source: &[Chroma; 2],
        prediction: &[Chroma; 2],
        mut around: Around,
    ) -> Coded<[Levels; CHROMA_BLOCKS]> {
        let coefficients: [[f32; 16]; CHROMA_BLOCKS] = std::array::from_fn(|index| {
            let at = (index % 2 * 4, index / 2 % 2 * 4);
            transformed(&source[index / 4], &prediction[index / 4], at)
        });
        let mut cost = 0.0;
        let levels = std::array::from_fn(|index| {
            let (levels, more) = self.choose(
                &coefficients[index],
                chroma_position(index),
                &mut around,
                self.steps.chroma,
            );
            cost += more;
            levels
        });
        Coded {
            levels,
            cost,
            error: energy(&coefficients),
        }
    }

    /// A block of luma with its own DC coefficient, the levels and their cost.
    pub fn luma_block(&self, coefficients: &[f32; 16], index: usize, around: &Around) -> (Levels, f32) {
        let position = luma_position(index, Kind::Luma);
        self.choose(coefficients, position, &mut around.clone(), self.steps.luma)
    }

    /// Notes for the blocks behind it whether a block of luma has tokens.
    pub fn note_block(index: usize, levels: &Levels, around: &mut Around) {
        around.set(luma_position(index, Kind::Luma), *levels != [0; 16]);
    }

    pub fn add_luma_block(&self, levels: &Levels, samples: &mut Square<4>) {
        add_block(levels, self.steps.luma, None, samples, (0, 0));
    }
}

/// The transformed differences of a block of its own and the sum of their sizes in the units of samples.
pub fn block_difference(source: &Square<4>, prediction: &Square<4>) -> ([f32; 16], f32) {
    let coefficients = transformed(source, prediction, (0, 0));
    let sum: f32 = coefficients.iter().map(|value| value.abs()).sum();
    (coefficients, sum / PLAIN.sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_follow_the_quantiser() {
        assert_eq!(index_of_qp(0.0), 0);
        assert!(index_of_qp(30.0) > index_of_qp(24.0));
    }
}
