//! The search of the vector of a block in another picture.

use super::{
    cdf::CdfContext,
    effort::Effort,
    motion::{Area, Motion, Prediction, Vector, predict, whole},
    picture::Reference,
    pixel::Pixel,
    symbols::Price,
    syntax::write_difference,
};
use crate::encoders::common::kernels::Block;

const EIGHTHS: i32 = 8;
const QUARTERS: f32 = 4.0;
/// Longest vectors that are searched, in samples.
const REACH: i32 = 240;
/// Quarters of a sample up to which the prices of differences are known apart.
const PRICED: usize = 1 << 11;
/// Steps of the search in whole samples, from large to small, where nothing is known about the motion.
const WIDE_STEPS: [i32; 5] = [16, 8, 4, 2, 1];
const MAX_ROUNDS: usize = 32;
/// First those along the axes.
const NEIGHBOURS: [(i32, i32); 8] = [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)];
/// Eighths of a sample.
const FINE_STEPS: [i32; 2] = [4, 2];

/// Prices of the differences of vectors.
pub struct VectorPrices([Vec<u32>; 2]);

impl VectorPrices {
    pub fn new(cdf: &mut CdfContext) -> Self {
        // the price of both parts being there is shared by them
        let mut of = |quarters: usize, is_column: bool| {
            let part = 2 * quarters as i32;
            let mut price = Price::default();
            let vector = if is_column {
                Vector { y: 0, x: part }
            } else {
                Vector { y: part, x: 0 }
            };
            write_difference(&mut price, cdf, vector);
            price.total
        };
        let mut table = |is_column: bool| {
            // the longest ones go up in steps, so few of them say it all
            let mut prices: Vec<u32> = Vec::with_capacity(PRICED);
            for quarters in 0..PRICED {
                let known = if quarters < 64 || quarters % 16 == 0 {
                    None
                } else {
                    prices.last().copied()
                };
                prices.push(known.unwrap_or_else(|| of(quarters, is_column)));
            }
            prices
        };
        Self([table(false), table(true)])
    }

    pub fn of(&self, difference: Vector) -> u32 {
        let part = |prices: &[u32], part: i32| prices[(part.unsigned_abs() as usize / 2).min(PRICED - 1)];
        part(&self.0[0], difference.y) + part(&self.0[1], difference.x)
    }
}

pub struct Search<'a, S> {
    pub reference: &'a Reference<S>,
    pub source: Block<'a, S>,
    pub area: Area,
    pub prices: &'a VectorPrices,
    /// `PRICE_UNIT` in the units of a sum of absolute differences.
    pub weight: f32,
    /// The vector that others are coded against.
    pub known: Vector,
    pub effort: &'a Effort,
}

struct Best {
    vector: Vector,
    cost: f32,
}

/// What a search found.
pub struct Found {
    pub vector: Vector,
    /// By the simple measure, without the price of the vector.
    pub difference: f32,
}

impl<S: Pixel> Search<'_, S> {
    fn price(&self, vector: Vector) -> f32 {
        self.weight * self.prices.of(vector.minus(self.known)) as f32
    }

    fn try_whole(&self, y: i32, x: i32, best: &mut Best) -> bool {
        if y.abs() > REACH || x.abs() > REACH {
            return false;
        }
        let vector = Vector {
            y: y * EIGHTHS,
            x: x * EIGHTHS,
        };
        let price = self.price(vector);
        if price >= best.cost {
            return false;
        }
        let from = whole(&self.reference.planes[0], self.area, vector);
        let limit = ((best.cost - price) as u32).saturating_add(1);
        let cost = price + S::sad(self.source, from, self.area.size(), limit) as f32;
        let is_better = cost < best.cost;
        if is_better {
            *best = Best { vector, cost };
        }
        is_better
    }

    /// How much the prediction by a vector differs.
    fn difference(&self, vector: Vector, prediction: &mut Prediction<S>) -> f32 {
        if let Some(between) = &self.reference.between {
            return between.difference(&self.reference.planes[0], self.source, self.area, vector) as f32;
        }
        let motion = Motion {
            reference: self.reference,
            vector,
        };
        predict(0, self.area, 0, &[motion], prediction);
        S::satd(self.source, prediction.block(), self.area.size()) as f32
    }

    /// The best vector: whole samples around the best of `starts` first, then parts of samples.
    pub fn run(
        &self,
        starts: impl Iterator<Item = Vector>,
        hint: Option<Vector>,
        prediction: &mut Prediction<S>,
    ) -> Found {
        let mut best = Best {
            vector: Vector::default(),
            cost: f32::INFINITY,
        };
        self.try_whole(0, 0, &mut best);
        for start in starts.chain(hint) {
            let near = |part: i32| (part + EIGHTHS / 2).div_euclid(EIGHTHS);
            self.try_whole(near(start.y), near(start.x), &mut best);
        }
        let steps = if hint.is_some() {
            self.effort.near_steps
        } else {
            &WIDE_STEPS
        };
        for step in steps {
            for _ in 0..MAX_ROUNDS {
                let (y, x) = (best.vector.y / EIGHTHS, best.vector.x / EIGHTHS);
                let mut has_moved = false;
                for (down, across) in NEIGHBOURS {
                    has_moved |= self.try_whole(y + down * step, x + across * step, &mut best);
                }
                if !has_moved {
                    break;
                }
            }
        }
        if self.effort.guesses_parts {
            let guess = self.guessed_parts(best.vector);
            self.refine([Some(best.vector), Some(guess), hint], &FINE_STEPS[1..], prediction)
        } else {
            self.refine([Some(best.vector), None, None], &FINE_STEPS, prediction)
        }
    }

    /// The vector with parts of samples where the differences around one in whole samples would be least if they lay on parabolas.
    fn guessed_parts(&self, vector: Vector) -> Vector {
        let difference = |y: i32, x: i32| {
            let vector = vector.plus(y * EIGHTHS, x * EIGHTHS);
            let from = whole(&self.reference.planes[0], self.area, vector);
            S::sad(self.source, from, self.area.size(), u32::MAX) as f32
        };
        let centre = difference(0, 0);
        let part = |before: f32, after: f32| {
            let bend = before + after - 2.0 * centre;
            if bend <= 0.0 {
                return 0;
            }
            let quarters = (before - after) / bend * QUARTERS / 2.0;
            quarters.round().clamp(-QUARTERS / 2.0, QUARTERS / 2.0) as i32 * EIGHTHS / QUARTERS as i32
        };
        vector.plus(
            part(difference(-1, 0), difference(1, 0)),
            part(difference(0, -1), difference(0, 1)),
        )
    }

    /// The best of some vectors and of those around it at parts of samples.
    fn refine(&self, starts: [Option<Vector>; 3], steps: &[i32], prediction: &mut Prediction<S>) -> Found {
        let mut best = Best {
            vector: Vector::default(),
            cost: f32::INFINITY,
        };
        let mut difference = 0.0;
        let mut look = |vector: Vector, best: &mut Best| {
            let of_vector = self.difference(vector, prediction);
            let cost = self.price(vector) + of_vector;
            if cost < best.cost {
                *best = Best { vector, cost };
                difference = of_vector;
            }
            cost
        };
        for (index, start) in starts.iter().enumerate() {
            if let Some(vector) = start
                && !starts[..index].contains(start)
            {
                look(*vector, &mut best);
            }
        }
        for &step in steps {
            let centre = best.vector;
            let mut look = |index: usize| {
                let (down, across) = NEIGHBOURS[index];
                look(centre.plus(down * step, across * step), &mut best)
            };
            let [up, down, left, right] = [0, 1, 2, 3].map(&mut look);
            // of the diagonal ones only the one between the two better sides
            look(4 + 2 * usize::from(right < left) + usize::from(down < up));
        }
        Found {
            vector: best.vector,
            difference,
        }
    }
}
