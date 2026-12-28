//! The search for what a macroblock and its parts look like in other frames.

use crate::encoders::vp8::{
    canvas::Square,
    intra::Samples,
    macroblock::{FrameCoder, ReferenceBits, References},
    reference::{Luma, MB, NEAR_STEPS, Picture, Search, Vector, WIDE_STEPS, difference, search},
    residual::LUMA_BLOCKS,
    vectors::{BlockVectors, Candidates, HALVES_ABOVE_EACH_OTHER, HALVES_SIDE_BY_SIDE, ModePrices, QUARTERS, Split},
};

#[derive(Clone, Copy)]
pub enum Motion {
    Whole(Vector),
    Split(Split),
}

impl Motion {
    /// The one that the macroblocks around see.
    pub const fn last(&self) -> Vector {
        match self {
            Self::Whole(vector) => *vector,
            Self::Split(split) => split.vectors[LUMA_BLOCKS - 1],
        }
    }

    pub const fn vectors(&self) -> BlockVectors {
        match self {
            Self::Whole(vector) => [*vector; LUMA_BLOCKS],
            Self::Split(split) => split.vectors,
        }
    }
}

/// A way to take a macroblock from another frame.
pub struct Move<'a> {
    pub reference: &'a Picture,
    pub motion: Motion,
    pub is_golden: bool,
    /// Bits besides those of the residual.
    pub bits: f32,
    /// Sum of differences and the price of the bits.
    pub difference: f32,
}

impl Move<'_> {
    pub fn predicted(&self, (x, y): (usize, usize)) -> Samples {
        let planes = &self.reference.planes;
        match &self.motion {
            Motion::Whole(vector) => Samples {
                luma: planes[0].predict(x, y, vector.map(|part| part * 2)),
                chroma: [1, 2].map(|plane| planes[plane].predict(x / 2, y / 2, *vector)),
            },
            Motion::Split(split) => {
                let mut samples = Samples {
                    luma: [[0; MB]; MB],
                    chroma: [[[0; MB / 2]; MB / 2]; 2],
                };
                for quarter in 0..4 {
                    let (column, row) = (quarter % 2, quarter / 2);
                    // all blocks of a quarter have the same one, which is then also that of chroma
                    let vector = split.vectors[row * 8 + column * 2];
                    let (left, top) = (column * 8, row * 8);
                    let block: Square<8> = planes[0].predict(x + left, y + top, vector.map(|part| part * 2));
                    put(&mut samples.luma, &block, (left, top));
                    for (plane, samples) in planes[1..].iter().zip(&mut samples.chroma) {
                        let (left, top) = (left / 2, top / 2);
                        let block: Square<4> = plane.predict(x / 2 + left, y / 2 + top, vector);
                        put(samples, &block, (left, top));
                    }
                }
                samples
            }
        }
    }
}

impl FrameCoder<'_> {
    fn bit_price(&self) -> f32 {
        self.quantizer.lambda.sqrt()
    }

    /// The best way into each reference, the better one first.
    pub fn choose_references<'a>(
        &self,
        (references, bits): &(References<'a>, ReferenceBits),
        target: &Luma,
        at: (usize, usize),
        candidates: &Candidates,
    ) -> (Move<'a>, Option<Move<'a>>) {
        let modes = candidates.prices();
        let find = |reference: &'a Picture, is_golden: bool, more: f32| {
            let (vector, cost) = self.choose_vector(reference, target, at, (candidates, &modes));
            Move {
                reference,
                motion: Motion::Whole(vector),
                is_golden,
                bits: more + candidates.bits(vector, &modes, &self.vectors),
                difference: cost + self.bit_price() * more,
            }
        };
        let last = find(references.last, false, bits.last);
        let golden = references.golden.map(|golden| find(golden, true, bits.golden));
        match golden {
            Some(golden) if golden.difference < last.difference => (golden, Some(last)),
            golden => (last, golden),
        }
    }

    fn choose_vector(
        &self,
        reference: &Picture,
        target: &Luma,
        at: (usize, usize),
        (candidates, modes): (&Candidates, &ModePrices),
    ) -> (Vector, f32) {
        let bit_price = self.bit_price();
        let price = |vector: Vector| {
            if candidates.is_codable(vector) && shows_picture::<MB>(at.1 * MB, vector) {
                bit_price * candidates.bits(vector, modes, &self.vectors)
            } else {
                f32::MAX
            }
        };
        let (x, y) = (at.0 * MB, at.1 * MB);
        let plane = &reference.planes[0];
        let way = Search {
            starts: &[[0; 2], candidates.nearest, candidates.near],
            steps: WIDE_STEPS,
            exact: &[candidates.nearest, candidates.near],
            refinement: self.effort.refinement,
        };
        search(plane, target, (x, y), &way, price)
    }

    /// The best way of each kind to divide a macroblock, only those that promise more than `whole`, the best one first.
    pub fn divide<'a>(
        &self,
        whole: &Move<'a>,
        target: &Luma,
        (column, row): (usize, usize),
        (candidates, around): (&Candidates, [&BlockVectors; 2]),
        price_of_reference: f32,
    ) -> [Option<Move<'a>>; 3] {
        const SIDE: usize = MB / 2;
        let Motion::Whole(vector) = whole.motion else {
            return [None, None, None];
        };
        let modes = candidates.prices();
        let bit_price = self.bit_price();
        let plane = &whole.reference.planes[0];
        let places: [(usize, usize); 4] = std::array::from_fn(|index| (index % 2 * SIDE, index / 2 * SIDE));
        let targets: [Square<SIDE>; 4] =
            places.map(|(x, y)| std::array::from_fn(|line| std::array::from_fn(|sample| target[y + line][x + sample])));
        let origin = (column * MB, row * MB);
        let at = |quarter: usize| (origin.0 + places[quarter].0, origin.1 + places[quarter].1);
        let is_allowed = |quarter: usize, vector: Vector| {
            candidates.is_codable(vector) && shows_picture::<SIDE>(at(quarter).1, vector)
        };
        let price = |quarter: usize, vector: Vector| {
            if is_allowed(quarter, vector) {
                bit_price * self.vectors.bits(candidates.difference(vector))
            } else {
                f32::MAX
            }
        };
        let starts = &[
            vector,
            candidates.nearest,
            candidates.near,
            around[0][LUMA_BLOCKS - 1],
            around[1][LUMA_BLOCKS - 1],
        ];
        let way = Search {
            starts,
            steps: NEAR_STEPS,
            exact: &[],
            refinement: self.effort.refinement,
        };
        let found: [Vector; 4] = std::array::from_fn(|quarter| {
            let price = |vector| price(quarter, vector);
            search(plane, &targets[quarter], at(quarter), &way, price).0
        });
        let tried = [found[0], found[1], found[2], found[3], vector];
        let differences: [[f32; 5]; 4] = std::array::from_fn(|quarter| {
            let (x, y) = at(quarter);
            tried.map(|vector| {
                let block = plane.predict(x, y, vector.map(|part| part * 2));
                difference(&targets[quarter], &block) as f32
            })
        });
        let mut best = [None, None, None];
        let mut consider = |place: usize, layout: usize, choice: [usize; 4]| {
            let quarters = choice.map(|index| tried[index]);
            if !quarters
                .iter()
                .enumerate()
                .all(|(quarter, &vector)| is_allowed(quarter, vector))
            {
                return;
            }
            let split = Split::of_quarters(layout, quarters);
            let bits = price_of_reference + candidates.split_bits(&split, around, &modes, &self.vectors);
            let sum: f32 = differences
                .iter()
                .zip(choice)
                .map(|(of_quarter, index)| of_quarter[index])
                .sum();
            let difference = sum + bit_price * bits;
            let best: &mut Option<Move<'a>> = &mut best[place];
            if difference < best.as_ref().map_or(whole.difference, |best| best.difference) {
                *best = Some(Move {
                    reference: whole.reference,
                    motion: Motion::Split(split),
                    is_golden: whole.is_golden,
                    bits,
                    difference,
                });
            }
        };
        consider(0, QUARTERS, [0, 1, 2, 3]);
        for first in [0, 1, 4] {
            for second in [2, 3, 4] {
                consider(1, HALVES_ABOVE_EACH_OTHER, [first, first, second, second]);
            }
        }
        for first in [0, 2, 4] {
            for second in [1, 3, 4] {
                consider(2, HALVES_SIDE_BY_SIDE, [first, second, first, second]);
            }
        }
        best.sort_by(|a, b| {
            let difference = |way: &Option<Move<'a>>| way.as_ref().map_or(f32::MAX, |way| way.difference);
            difference(a).total_cmp(&difference(b))
        });
        best
    }
}

/// Whether a block at the line `y` that a vector moves holds any line of the picture and not only repetitions of the first one. ffmpeg
/// does not wait for the first line when it decodes frames side by side, and shows wrong samples.
const fn shows_picture<const N: usize>(y: usize, vector: Vector) -> bool {
    y as i32 + (vector[0] >> 2) > -(N as i32)
}

fn put<const N: usize, const M: usize>(samples: &mut Square<N>, block: &Square<M>, (x, y): (usize, usize)) {
    for (row, block) in samples[y..].iter_mut().zip(block) {
        row[x..x + M].copy_from_slice(block);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_above_the_picture_show_nothing_of_it() {
        assert!(!shows_picture::<MB>(0, [-(MB as i32) * 4, 0]));
        assert!(shows_picture::<MB>(0, [-(MB as i32) * 4 + 4, 0]));
        assert!(shows_picture::<MB>(MB, [-(MB as i32) * 4, 0]));
    }
}
