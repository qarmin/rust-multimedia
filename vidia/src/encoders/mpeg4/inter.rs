//! Macroblocks predicted from the picture before, or from both sides.

use crate::encoders::{
    common::blocks::{
        self, BLOCKS, BitWriter, HALF_MB, LUMA_BLOCKS, MB, Reach, Reference, Samples, Seeker, Vector, averaged,
        block_origin, predict, vector_bits,
    },
    mpeg4::{
        coder::{Canvas, MbInfo, chroma_pattern, luma_pattern},
        motion::{Neighbours, Quarters, SMALLEST_RANGE, chroma_vector, direct_vectors, put_vector, reach},
        tables,
        vlc::put_code,
    },
};

const INTER_MB_TYPE: u8 = 0;
const QUARTERS_MB_TYPE: u8 = 2;
/// Bits by which the code of the type of a macroblock with four vectors is longer.
const QUARTERS_BITS: i32 = 2;
const ALL_LUMA_BLOCKS: u8 = (1 << LUMA_BLOCKS) - 1;
/// Rough price of an intra macroblock against an inter one, in the units of a sum of differences.
const INTRA_BIAS: i32 = 300;

/// How a macroblock between two pictures is predicted, in the order of the codes: a code has as many bits.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    /// Along the vector of the same place in the picture after this one.
    Direct = 1,
    Both,
    Backward,
    Forward,
}

/// The best way with its vectors into both pictures.
struct Choice {
    way: Way,
    vectors: [Quarters; 2],
    cost: i32,
}

fn prediction(reference: &Reference, place: (usize, usize), vectors: &Quarters, round_down: bool) -> Samples {
    let chroma = chroma_vector(vectors);
    predict(&reference.picture, place, *vectors, chroma, round_down)
}

impl Canvas<'_> {
    fn neighbours(&self, (column, row): (usize, usize)) -> Neighbours {
        let (c, r) = (column as isize, row as isize);
        let vectors = |column, row| self.info(column, row).map(|info| info.vectors);
        Neighbours {
            left: vectors(c - 1, r),
            above: vectors(c, r - 1),
            above_right: vectors(c + 1, r - 1),
        }
    }

    fn target(&self, (column, row): (usize, usize)) -> [[u8; MB]; MB] {
        self.source.planes[0].block(column * MB, row * MB)
    }

    /// A vector for each quarter near that of the whole macroblock, with the cost of all.
    fn search_quarters(
        &self,
        reference: &Reference,
        place: (usize, usize),
        whole: Vector,
        neighbours: &Neighbours,
    ) -> (Quarters, i32) {
        let mut quarters = Quarters::default();
        let mut sum = QUARTERS_BITS * self.vector_bit_price;
        for quarter in 0..LUMA_BLOCKS {
            let (plane, x, y) = block_origin(quarter, place.0, place.1);
            let predictor = neighbours.predict(quarter, &quarters);
            let seeker = Seeker::<HALF_MB> {
                reference: &reference.picture.planes[plane],
                target: &self.source.planes[plane].block(x, y),
                origin: (x, y),
                predictor,
                bit_price: self.vector_bit_price,
                reach: self.quarters_reach,
            };
            let (vector, cost) = seeker.search_near([whole, predictor]);
            quarters[quarter] = vector;
            // there may be no vector that is allowed
            sum = sum.saturating_add(cost);
        }
        (quarters, sum)
    }

    pub fn predicted_macroblock(&mut self, place: (usize, usize), reference: &Reference) {
        let neighbours = self.neighbours(place);
        let predictor = neighbours.predict(0, &Quarters::default());
        let target = self.target(place);
        let index = self.index(place);
        let (whole, whole_cost) = Seeker {
            reference: &reference.picture.planes[0],
            target: &target,
            origin: (place.0 * MB, place.1 * MB),
            predictor,
            bit_price: self.vector_bit_price,
            reach: reach(self.ranges[0]),
        }
        .choose(self.fields[0][index]);
        let (quarters, quarters_cost) = self.search_quarters(reference, place, whole, &neighbours);
        let is_whole = whole_cost <= quarters_cost;
        let vectors = if is_whole { [whole; LUMA_BLOCKS] } else { quarters };
        if whole_cost.min(quarters_cost) > blocks::deviation(&target) + INTRA_BIAS {
            self.intra_macroblock(place, true);
            return;
        }
        let residual = self.residual(place, &prediction(reference, place, &vectors, self.round_down));
        let is_skipped = is_whole && whole == [0, 0] && residual.is_empty();
        self.out.flag(is_skipped);
        if !is_skipped {
            let kind = if is_whole { INTER_MB_TYPE } else { QUARTERS_MB_TYPE };
            put_code(
                &mut self.out,
                &tables::INTER_MACROBLOCKS,
                (kind, chroma_pattern(residual.coded)),
            );
            let pattern = ALL_LUMA_BLOCKS - luma_pattern(residual.coded);
            put_code(&mut self.out, &tables::LUMA_PATTERNS, pattern);
            for quarter in 0..if is_whole { 1 } else { LUMA_BLOCKS } {
                let predictor = neighbours.predict(quarter, &vectors);
                put_vector(&mut self.out, vectors[quarter], predictor, self.ranges[0]);
            }
        }
        self.put_residual(place, &residual);
        self.infos[index] = MbInfo {
            vectors,
            is_skipped,
            ..MbInfo::default()
        };
    }

    /// The best way besides the direct one.
    fn choose_way(&self, place: (usize, usize), around: [&Reference; 2], predictors: [Vector; 2]) -> Choice {
        let target = self.target(place);
        let origin = (place.0 * MB, place.1 * MB);
        let index = self.index(place);
        let price = self.vector_bit_price;
        let found: [(Vector, i32); 2] = std::array::from_fn(|side| {
            Seeker {
                reference: &around[side].picture.planes[0],
                target: &target,
                origin,
                predictor: predictors[side],
                bit_price: price,
                reach: reach(self.ranges[side]),
            }
            .choose(self.fields[side][index])
        });
        let vectors = found.map(|(vector, _)| vector);
        let [before, after] = std::array::from_fn(|side| {
            around[side].picture.planes[0].predict::<MB>(origin.0, origin.1, vectors[side], false)
        });
        let both_bits: i32 = (0..2).map(|side| vector_bits(vectors[side], predictors[side])).sum();
        let both = blocks::sad(&target, &blocks::average(&before, &after), i32::MAX) + price * both_bits;
        let [(_, forward), (_, backward)] = found;
        let mut best = (Way::Both, both + price * Way::Both as i32);
        for (way, cost) in [(Way::Backward, backward), (Way::Forward, forward)] {
            let cost = cost + price * way as i32;
            if cost < best.1 {
                best = (way, cost);
            }
        }
        Choice {
            way: best.0,
            vectors: vectors.map(|vector| [vector; LUMA_BLOCKS]),
            cost: best.1,
        }
    }

    /// Whether every decoder takes these vectors the same way: ffmpeg moves quarters that begin behind the picture back to its end.
    fn allows_quarters(&self, place: (usize, usize), vectors: &[Quarters; 2]) -> bool {
        let is_whole = |quarters: &Quarters| quarters.iter().all(|vector| *vector == quarters[0]);
        let reach = Reach {
            limit: i32::MAX,
            ..self.quarters_reach
        };
        vectors.iter().all(is_whole)
            || vectors.iter().all(|quarters| {
                (0..LUMA_BLOCKS).all(|quarter| {
                    let (plane, x, y) = block_origin(quarter, place.0, place.1);
                    reach.allows(&self.source.planes[plane], HALF_MB, (x, y), quarters[quarter])
                })
            })
    }

    fn luma_difference(&self, place: (usize, usize), samples: &Samples) -> i32 {
        let of_block = |block: usize| {
            let (plane, x, y) = block_origin(block, place.0, place.1);
            blocks::sad(&self.source.planes[plane].block(x, y), &samples[block], i32::MAX)
        };
        (0..LUMA_BLOCKS).map(of_block).sum()
    }

    /// `predictors` are the vectors of the macroblocks before that have them.
    pub fn macroblock_between(&mut self, place: (usize, usize), around: [&Reference; 2], predictors: &mut [Vector; 2]) {
        let [before, after] = around;
        let there = after.movements[self.index(place)];
        if there.is_skipped {
            let samples = prediction(before, place, &Quarters::default(), false);
            blocks::put_samples(&mut self.recon, place, &samples);
            return;
        }
        let distances = [before, after].map(|reference| (self.number - reference.number) as i32);
        let direct = direct_vectors(there.vectors, distances);
        let samples = |side: usize, vectors: &[Quarters; 2]| prediction(around[side], place, &vectors[side], false);
        let along = averaged(&samples(0, &direct), &samples(1, &direct));
        let Choice { mut way, vectors, cost } = self.choose_way(place, around, *predictors);
        if self.allows_quarters(place, &direct) && self.luma_difference(place, &along) <= cost {
            way = Way::Direct;
        }
        let predicted = match way {
            Way::Direct => along,
            Way::Both => averaged(&samples(0, &vectors), &samples(1, &vectors)),
            Way::Backward => samples(1, &vectors),
            Way::Forward => samples(0, &vectors),
        };
        let residual = self.residual(place, &predicted);
        let is_implied = way == Way::Direct && residual.is_empty();
        self.out.flag(is_implied);
        if !is_implied {
            self.put_way(way, residual.coded);
            let uses = [way != Way::Backward, way != Way::Forward];
            for side in 0..2 {
                if way == Way::Direct || !uses[side] {
                    continue;
                }
                let [vector, ..] = vectors[side];
                put_vector(&mut self.out, vector, predictors[side], self.ranges[side]);
                predictors[side] = vector;
            }
            if way == Way::Direct {
                put_vector(&mut self.out, [0; 2], [0; 2], SMALLEST_RANGE);
            }
        }
        self.put_residual(place, &residual);
    }

    /// The kind of a macroblock between two pictures and which of its blocks are coded.
    fn put_way(&mut self, way: Way, coded: [bool; BLOCKS]) {
        let has_residual = coded.contains(&true);
        self.out.flag(!has_residual);
        put_unary(&mut self.out, way as u32);
        if has_residual {
            for is_coded in coded {
                self.out.flag(is_coded);
            }
            if way != Way::Direct {
                self.out.flag(false); // the same quantiser
            }
        }
    }
}

/// Zeros and a one, together `length` bits.
fn put_unary(out: &mut BitWriter, length: u32) {
    out.put(1, length);
}
