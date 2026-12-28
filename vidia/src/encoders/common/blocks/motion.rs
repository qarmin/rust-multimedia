//! Search of motion vectors in half samples.

use super::picture::{MB, Plane};

/// Horizontal and vertical part in half samples.
pub type Vector = [i32; 2];

/// Distances of the search in whole samples, from the widest to the closest.
const STEPS: [i32; 4] = [8, 4, 2, 1];
const MAX_ROUNDS: usize = 24;
const NEIGHBOURS: [Vector; 8] = [[-1, 0], [1, 0], [0, -1], [0, 1], [-1, -1], [1, -1], [-1, 1], [1, 1]];

/// Where predictions may lie.
#[derive(Debug, Clone, Copy)]
pub enum Area {
    /// In the picture, with the sample after the block that a half reads.
    Inside,
    /// Anywhere, as the edges of the picture go on.
    Everywhere,
    /// Anywhere with the first sample left of and above these ends.
    Before([i32; 2]),
}

/// Which vectors a stream may have.
#[derive(Debug, Clone, Copy)]
pub struct Reach {
    /// Parts of a vector are from `-limit` to `limit - 1`.
    pub limit: i32,
    pub area: Area,
}

impl Reach {
    pub fn allows(self, reference: &Plane, side: usize, (x, y): (usize, usize), vector: Vector) -> bool {
        let start = [x as i32 + (vector[0] >> 1), y as i32 + (vector[1] >> 1)];
        let is_inside = |axis: usize, size: usize| {
            start[axis] >= 0 && start[axis] + side as i32 + (vector[axis] & 1) <= size as i32
        };
        vector.iter().all(|part| (-self.limit..self.limit).contains(part))
            && match self.area {
                Area::Inside => is_inside(0, reference.width) && is_inside(1, reference.height),
                Area::Everywhere => true,
                Area::Before(ends) => start[0] < ends[0] && start[1] < ends[1],
            }
    }
}

#[derive(Clone, Copy)]
struct Found {
    vector: Vector,
    /// Sum of the absolute differences and the price of the vector.
    cost: i32,
}

/// A macroblock or a quarter of it that looks for its place in another picture.
pub struct Seeker<'a, const SIDE: usize> {
    pub reference: &'a Plane,
    pub target: &'a [[u8; SIDE]; SIDE],
    pub origin: (usize, usize),
    /// The vector that costs the least bits.
    pub predictor: Vector,
    /// In the units of a sum of differences.
    pub bit_price: i32,
    pub reach: Reach,
}

impl<const SIDE: usize> Seeker<'_, SIDE> {
    fn consider(&self, vector: Vector, best: &mut Found) {
        if vector == best.vector && best.cost < i32::MAX
            || !self.reach.allows(self.reference, SIDE, self.origin, vector)
        {
            return;
        }
        let price = self.bit_price * vector_bits(vector, self.predictor);
        if price < best.cost {
            let limit = best.cost - price;
            let cost = price + self.reference.difference(self.target, self.origin, vector, limit);
            if cost < best.cost {
                *best = Found { vector, cost };
            }
        }
    }

    /// Considers the neighbours of the best vector at a distance.
    fn around(&self, distance: i32, best: &mut Found) {
        let centre = best.vector;
        for [dx, dy] in NEIGHBOURS {
            self.consider([centre[0] + dx * distance, centre[1] + dy * distance], best);
        }
    }

    /// Goes on from neighbour to neighbour as long as one is better.
    fn walk(&self, distance: i32, best: &mut Found) {
        let mut before: Option<Vector> = None;
        for _ in 0..MAX_ROUNDS {
            let centre = best.vector;
            for [dx, dy] in NEIGHBOURS {
                let vector = [centre[0] + dx * distance, centre[1] + dy * distance];
                let is_known = before
                    .is_some_and(|before| (0..2).all(|axis| vector[axis].abs_diff(before[axis]) <= distance as u32));
                if !is_known {
                    self.consider(vector, best);
                }
            }
            if best.vector == centre {
                break;
            }
            before = Some(centre);
        }
    }

    fn best_of(&self, vectors: impl IntoIterator<Item = Vector>) -> Found {
        let mut best = Found {
            vector: [0; 2],
            cost: i32::MAX,
        };
        for vector in vectors {
            self.consider(vector, &mut best);
        }
        best
    }

    /// The better one of `found`, the vector that is expected and none at all, with its cost.
    pub fn choose(&self, found: Vector) -> (Vector, i32) {
        let Found { vector, cost } = self.best_of([found, self.predictor, [0; 2]]);
        (vector, cost)
    }

    /// The best vector near `starts` with its cost.
    pub fn search_near(&self, starts: impl IntoIterator<Item = Vector>) -> (Vector, i32) {
        let mut best = self.best_of(starts);
        self.walk(1, &mut best);
        (best.vector, best.cost)
    }

    /// Around the best of `starts` in whole samples first, then the half samples next to it.
    fn search(&self, starts: impl IntoIterator<Item = Vector>) -> Vector {
        let mut best = self.best_of(starts.into_iter().map(|start| start.map(|part| part & !1)));
        for step in STEPS {
            self.walk(step * 2, &mut best);
        }
        self.around(1, &mut best);
        best.vector
    }
}

/// Where every macroblock of a picture is found in another one. `hints` are vectors to begin with, as those of another picture in the same
/// places, and `bit_price` is in the units of a sum of differences.
pub fn motion_field(
    reference: &Plane,
    source: &Plane,
    hints: impl Fn(usize) -> Option<Vector>,
    bit_price: i32,
    reach: Reach,
) -> Vec<Vector> {
    let columns = source.width / MB;
    let mut field: Vec<Vector> = Vec::with_capacity(columns * source.height / MB);
    for index in 0..columns * (source.height / MB) {
        let (column, row) = (index % columns, index / columns);
        let left = if column > 0 { field[index - 1] } else { [0; 2] };
        let above = index.checked_sub(columns).map(|above| field[above]);
        let above_right = index.checked_sub(columns - 1).filter(|_| column + 1 < columns);
        let origin = (column * MB, row * MB);
        let seeker = Seeker::<MB> {
            reference,
            target: &source.block(origin.0, origin.1),
            origin,
            predictor: left,
            bit_price,
            reach,
        };
        let others = [above, above_right.map(|at| field[at]), hints(index)];
        field.push(seeker.search([[0; 2], left].into_iter().chain(others.into_iter().flatten())));
    }
    field
}

/// A difference of vectors as it is written: a decoder comes back into the range on the other side.
pub const fn wrapped(difference: i32, limit: i32) -> i32 {
    (difference + limit).rem_euclid(2 * limit) - limit
}

/// About the length of the code of a vector when `predictor` is expected.
pub fn vector_bits(vector: Vector, predictor: Vector) -> i32 {
    let bits = |axis: usize| 2 * (vector[axis].abs_diff(predictor[axis]) + 1).ilog2() as i32 + 1;
    bits(0) + bits(1)
}

/// Sum of the differences from the mean, which is what an intra block has to code.
pub fn deviation(target: &[[u8; MB]; MB]) -> i32 {
    let samples = target.as_flattened();
    let mean = samples.iter().map(|&value| i32::from(value)).sum::<i32>() / samples.len() as i32;
    samples.iter().map(|&value| (i32::from(value) - mean).abs()).sum()
}
