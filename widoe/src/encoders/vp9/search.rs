//! The search of the vector of a block in the frame before.

use crate::encoders::{
    common::kernels::Block,
    vp9::{
        inter::{self, Surroundings},
        motion::{VectorPrices, has_eighths},
        picture::{Plane, ReferencePlane},
        pixel::Pixel,
        types::{Interpolation, Vector},
    },
};

const EIGHTHS: i32 = 8;
/// Longest vectors that are searched, in samples.
const REACH: i32 = 240;
/// Steps of the search in whole samples, from large to small, where nothing is known about the motion and where something is.
const WIDE_STEPS: [i32; 5] = [16, 8, 4, 2, 1];
const NEAR_STEPS: [i32; 3] = [4, 2, 1];
const MAX_ROUNDS: usize = 32;
/// First those along the axes.
const NEIGHBOURS: [(i32, i32); 8] = [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)];
const BLOCK: usize = 64;

pub struct Search<'a, S> {
    pub reference: &'a ReferencePlane<S>,
    pub source: &'a Plane<S>,
    pub around: &'a Surroundings,
    pub prices: &'a VectorPrices,
    /// Price of the unit of `prices` in the units of a sum of absolute differences.
    pub price_weight: f32,
    /// The prediction that vectors are coded against.
    pub best: Vector,
}

struct Best {
    vector: Vector,
    cost: f32,
}

impl<S: Pixel> Search<'_, S> {
    fn size(&self) -> (usize, usize) {
        (self.around.size.width(), self.around.size.height())
    }

    fn source(&self) -> Block<'_, S> {
        let place = self.around.row * 8 * self.source.stride + self.around.column * 8;
        (&self.source.samples[place..], self.source.stride)
    }

    fn price(&self, vector: Vector) -> f32 {
        self.price_weight * self.prices.of(vector, self.best) as f32
    }

    fn try_whole(&self, row: i32, column: i32, best: &mut Best) -> bool {
        if row.abs() > REACH || column.abs() > REACH {
            return false;
        }
        let vector = Vector {
            row: (row * EIGHTHS) as i16,
            column: (column * EIGHTHS) as i16,
        };
        let price = self.price(vector);
        if price >= best.cost {
            return false;
        }
        let [dx, dy] = self.around.clamp(vector, 0);
        let at = |position: usize, distance: i32| (position * 8) as i32 + (distance >> inter::POSITION_BITS);
        let from = self.reference.from(at(self.around.column, dx), at(self.around.row, dy));
        let limit = ((best.cost - price) as u32).saturating_add(1);
        let cost = price + S::sad(self.source(), (from, self.reference.stride), self.size(), limit) as f32;
        if cost < best.cost {
            *best = Best { vector, cost };
            return true;
        }
        false
    }

    /// How much the prediction by a vector differs.
    fn difference(&self, vector: Vector) -> f32 {
        let mut prediction = [S::default(); BLOCK * BLOCK];
        inter::predict(
            self.reference,
            (self.around.column * 8, self.around.row * 8),
            self.size(),
            self.around.clamp(vector, 0),
            Interpolation::Regular,
            (&mut prediction, BLOCK),
        );
        S::satd(self.source(), (&prediction, BLOCK), self.size()) as f32
    }

    /// The best vector: whole samples around the best of `starts` first, then parts of samples.
    pub fn run(&self, starts: &[Vector], is_known: bool) -> Vector {
        let mut best = Best {
            vector: Vector::default(),
            cost: f32::INFINITY,
        };
        self.try_whole(0, 0, &mut best);
        for start in starts {
            let near = |part: i16| (i32::from(part) + EIGHTHS / 2).div_euclid(EIGHTHS);
            self.try_whole(near(start.row), near(start.column), &mut best);
        }
        let steps = if is_known { &NEAR_STEPS[..] } else { &WIDE_STEPS };
        for step in steps {
            for _ in 0..MAX_ROUNDS {
                let centre = [best.vector.row, best.vector.column].map(|part| i32::from(part) / EIGHTHS);
                let mut has_moved = false;
                for (row, column) in NEIGHBOURS {
                    has_moved |= self.try_whole(centre[0] + row * step, centre[1] + column * step, &mut best);
                }
                if !has_moved {
                    break;
                }
            }
        }
        self.refine(best.vector)
    }

    fn refine(&self, start: Vector) -> Vector {
        let mut best = Best {
            vector: start,
            cost: self.difference(start) + self.price(start),
        };
        let steps: &[i16] = if has_eighths(self.best) { &[4, 2, 1] } else { &[4, 2] };
        for &step in steps {
            let centre = best.vector;
            let mut look = |index: usize| {
                let (row, column) = NEIGHBOURS[index];
                let vector = Vector {
                    row: centre.row + row as i16 * step,
                    column: centre.column + column as i16 * step,
                };
                let cost = self.price(vector) + self.difference(vector);
                if cost < best.cost {
                    best = Best { vector, cost };
                }
                cost
            };
            let [up, down, left, right] = [0, 1, 2, 3].map(&mut look);
            // of the diagonal ones only the one between the two better sides
            look(4 + 2 * usize::from(right < left) + usize::from(down < up));
        }
        best.vector
    }
}
