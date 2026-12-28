//! The search of motion vectors: whole positions for all parts of a macroblock at once by the sums of differences, then the fractions for one
//! part by the Hadamard transform.

use super::{
    motion::{QUARTER, Shape, Vector, component_bits},
    picture::MB,
    reference::Reference,
};
use crate::encoders::common::kernels::{quadrant_sads, satd, satd_of_average};

/// Whole samples that a vector may span; the levels of the standard allow more.
const MAX_DISPLACEMENT: i32 = 240;
const STEPS: [i32; 3] = [4, 2, 1];
const MAX_MOVES: usize = 32;
const NEIGHBOURS: [Vector; 8] = [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)];
/// The first of them share a row or a column with the middle; larger steps look only at those.
const CROSS: usize = 4;
const HALF: i32 = 2;

pub(super) const SHAPES: usize = 9;
/// Sums over the parts of a macroblock from those of its quadrants, in the order of `index_of`.
const fn shape_sums([a, b, c, d]: [u32; 4]) -> [u32; SHAPES] {
    [a + b + c + d, a + b, c + d, a + c, b + d, a, b, c, d]
}

const fn index_of(shape: Shape) -> usize {
    match shape {
        Shape::Whole => 0,
        Shape::Top => 1,
        Shape::Bottom => 2,
        Shape::Left => 3,
        Shape::Right => 4,
        Shape::Quadrant(index) => 5 + index as usize,
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Found {
    pub(super) vector: Vector,
    /// Differences and the weighted bits of the vector.
    pub(super) cost: u32,
}

/// The best vector of every part of a macroblock.
#[derive(Clone, Copy)]
pub(super) struct Field([Found; SHAPES]);

impl Field {
    pub(super) const fn get(&self, shape: Shape) -> Found {
        self.0[index_of(shape)]
    }
}

/// One macroblock of the source against one reference.
pub(super) struct Search<'a> {
    pub(super) source: &'a [u8; MB * MB],
    pub(super) reference: &'a Reference,
    pub(super) mbx: usize,
    pub(super) mby: usize,
    /// Weight of a bit against the differences.
    pub(super) bit: u32,
    /// Samples from the other list that the fractions are averaged with, in the place of the macroblock.
    pub(super) other: Option<&'a [u8; MB * MB]>,
}

impl Search<'_> {
    pub(super) fn allows(&self, vector: Vector) -> bool {
        const LIMIT: i32 = MAX_DISPLACEMENT * QUARTER;
        vector.0.abs() <= LIMIT && vector.1.abs() <= LIMIT && self.reference.reaches(self.mbx, self.mby, vector)
    }

    pub(super) fn vector_cost(&self, vector: Vector, predicted: Vector) -> u32 {
        self.bit * (component_bits(vector.0 - predicted.0) + component_bits(vector.1 - predicted.1))
    }

    /// Looks at the whole positions next to `starts` and walks from the best one.
    pub(super) fn whole_positions(&self, starts: &[Vector], predicted: Vector) -> Field {
        let mut best = [Found {
            vector: (0, 0),
            cost: u32::MAX,
        }; SHAPES];
        let mut seen: Vec<Vector> = Vec::with_capacity(64);
        let mut look = |vector: Vector| {
            if seen.contains(&vector) || !self.allows(vector) {
                return false;
            }
            seen.push(vector);
            let block = self
                .reference
                .whole(self.mbx * MB, self.mby * MB, (vector.0 / QUARTER, vector.1 / QUARTER));
            let sums = quadrant_sads((self.source, MB), block);
            let price = self.vector_cost(vector, predicted);
            let mut improved = false;
            for (index, (sum, known)) in shape_sums(sums).into_iter().zip(&mut best).enumerate() {
                let cost = price + sum;
                if cost < known.cost {
                    *known = Found { vector, cost };
                    improved |= index == 0;
                }
            }
            improved
        };
        let mut centre = (0, 0);
        look(centre);
        for start in starts {
            let rounded = ((start.0 + 2) & !3, (start.1 + 2) & !3);
            if look(rounded) {
                centre = rounded;
            }
        }
        for step in STEPS {
            for _ in 0..MAX_MOVES {
                let around = centre;
                for (dx, dy) in NEIGHBOURS
                    .into_iter()
                    .take(if step > 1 { CROSS } else { NEIGHBOURS.len() })
                {
                    let vector = (around.0 + dx * step * QUARTER, around.1 + dy * step * QUARTER);
                    if look(vector) {
                        centre = vector;
                    }
                }
                if centre == around {
                    break;
                }
            }
        }
        Field(best)
    }

    fn transformed_cost(&self, shape: Shape, vector: Vector, predicted: Vector) -> u32 {
        let (left, top, _) = shape.rect();
        let (left, top) = (left as usize, top as usize);
        let (x, y, size) = (self.mbx * MB + left, self.mby * MB + top, shape.size());
        let source = (&self.source[top * MB + left..], MB);
        let differences = if let Some(other) = self.other {
            let mut scratch = [0; MB * MB];
            let prediction = self.reference.luma(x, y, vector, size, &mut scratch);
            satd_of_average(source, prediction, (&other[top * MB + left..], MB), size)
        } else {
            match self.reference.luma_sources(x, y, vector) {
                (first, None) => satd(source, first, size),
                (first, Some(second)) => satd_of_average(source, first, second, size),
            }
        };
        differences + self.vector_cost(vector, predicted)
    }

    /// The best of `starts` for one part, then of the positions around it at half and at quarter samples.
    pub(super) fn fractions(&self, shape: Shape, starts: &[Vector], predicted: Vector) -> Found {
        let mut best = Found {
            vector: (0, 0),
            cost: u32::MAX,
        };
        let look = |vector: Vector, best: &mut Found| {
            if !self.allows(vector) {
                return u32::MAX;
            }
            let cost = self.transformed_cost(shape, vector, predicted);
            if cost < best.cost {
                *best = Found { vector, cost };
            }
            cost
        };
        for (index, &start) in starts.iter().enumerate() {
            if !starts[..index].contains(&start) {
                look(start, &mut best);
            }
        }
        for step in [HALF, 1] {
            let (x, y) = best.vector;
            let mut better = |a: Vector, b: Vector| if look(a, &mut best) <= look(b, &mut best) { a } else { b };
            let side = better((x - step, y), (x + step, y));
            let level = better((x, y - step), (x, y + step));
            look((side.0, level.1), &mut best);
        }
        best
    }
}
