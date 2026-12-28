//! The best way to predict a macroblock of a B picture: from the pictures before and behind it, or from both at once.

use super::{
    Choice, Decision,
    inter::{Trial, reference_bits},
};
use crate::encoders::{
    common::kernels::{average, satd},
    h264::{
        motion::{LISTS, Motion, Partition, Shape, Split, Vector},
        picture::MB,
        search::{Field, Found, SHAPES},
    },
};

/// A skipped macroblock that costs less than this many weighted bits is taken without a search.
const SKIP_BITS: f32 = 20.0;
const ONE_LIST_BITS: u32 = 3;
const BOTH_LISTS_BITS: u32 = 5;
const DIRECT_QUADRANT_BITS: u32 = 1;
/// Both vectors of an average are searched again when it is worse than the best single one by less than this share.
const REFINE_SHARE: u32 = 32;
/// The second choice for the whole macroblock is tried too when it costs less than this share more than the best one.
const SECOND_SHARE: u32 = 32;

/// The best whole vectors into one list, with the luma they give.
struct Side {
    ref_idx: usize,
    found: Found,
    field: Field,
}

#[derive(Clone, Copy)]
struct Offer {
    motion: Motion,
    cost: u32,
    derived: bool,
}

impl Decision<'_> {
    fn side(&self, list: usize) -> Side {
        let mut best: Option<Side> = None;
        let count = self.lists[list].len();
        for ref_idx in 0..count.min(self.effort.references) {
            let search = self.search(list, ref_idx);
            let predicted = self.setting.around.predict_whole(list, ref_idx as i8);
            let field = search.whole_positions(&self.starts(list, ref_idx, None), predicted);
            let mut found = search.fractions(Shape::Whole, &[field.get(Shape::Whole).vector, predicted], predicted);
            found.cost += reference_bits(ref_idx, count) * self.motion_bit;
            if best.as_ref().is_none_or(|known| found.cost < known.found.cost) {
                best = Some(Side { ref_idx, found, field });
            }
        }
        best.expect("a B picture has pictures in both lists")
    }

    /// The best of either list and both for a part; `inside` is the motion of the parts before it.
    fn part(&self, sides: &[Side; 2], shape: Shape, inside: &[Motion; 4]) -> [Offer; 3] {
        let mut luma = [[0; MB * MB]; 2];
        let around = &self.setting.around;
        let predicted = LISTS.map(|list| around.predict(shape, inside, list, sides[list].ref_idx as i8));
        let mut found = LISTS.map(|list| {
            if shape == Shape::Whole {
                return sides[list].found;
            }
            let starts = [
                sides[list].field.get(shape).vector,
                sides[list].found.vector,
                predicted[list],
            ];
            self.search(list, sides[list].ref_idx)
                .fractions(shape, &starts, predicted[list])
        });
        let one = |list: usize, vector: Vector| Motion::one(list, sides[list].ref_idx as u8, vector);
        let single = LISTS.map(|list| Offer {
            motion: one(list, found[list].vector),
            cost: found[list].cost + ONE_LIST_BITS * self.motion_bit,
            derived: false,
        });
        for list in LISTS {
            self.predict_luma(shape, (list, sides[list].ref_idx, found[list].vector), &mut luma[list]);
        }
        let price = |found: &[Found; 2]| {
            let vectors: u32 = LISTS
                .iter()
                .map(|&list| self.search(list, 0).vector_cost(found[list].vector, predicted[list]))
                .sum();
            vectors + BOTH_LISTS_BITS * self.motion_bit
        };
        let (left, top, _) = shape.rect();
        let at = top as usize * MB + left as usize;
        let mut mean = [0; MB * MB];
        average((&luma[0][at..], MB), (&luma[1][at..], MB), shape.size(), &mut mean);
        let mut cost = satd((&self.source.luma[at..], MB), (&mean, MB), shape.size()) + price(&found);
        let least = single[0].cost.min(single[1].cost);
        if cost < least + least / REFINE_SHARE {
            for list in [1, 0] {
                let search = crate::encoders::h264::search::Search {
                    other: Some(&luma[1 - list]),
                    ..self.search(list, sides[list].ref_idx)
                };
                let better = search.fractions(shape, &[found[list].vector], predicted[list]);
                let other = self
                    .search(1 - list, 0)
                    .vector_cost(found[1 - list].vector, predicted[1 - list]);
                let total = better.cost + other + BOTH_LISTS_BITS * self.motion_bit;
                if total < cost {
                    cost = total;
                    found[list] = better;
                    self.predict_luma(shape, (list, sides[list].ref_idx, better.vector), &mut luma[list]);
                }
            }
        }
        let both = Offer {
            motion: Motion::both(one(0, found[0].vector), one(1, found[1].vector)),
            cost,
            derived: false,
        };
        [single[0], single[1], both]
    }

    /// The best motion of the parts of a split and its cost, when whole positions promise something.
    fn split_b(&self, sides: &[Side; 2], split: Split, direct: Option<&[Offer; 4]>) -> Option<(Partition, u32)> {
        let shapes = split.shapes();
        let least = |shape: Shape| sides[0].field.get(shape).cost.min(sides[1].field.get(shape).cost);
        let guess: u32 = shapes.iter().map(|&shape| least(shape)).sum();
        if guess as f32 >= least(Shape::Whole) as f32 * self.effort.split_promise {
            return None;
        }
        let mut partition = Partition::of(split, [Motion::NONE; 4]);
        let mut total = 0;
        for &shape in shapes {
            let options = self.part(sides, shape, &partition.motion);
            let derived = (split == Split::Quad)
                .then(|| direct.map(|direct| direct[shape.first_quadrant()]))
                .flatten();
            let best = options.into_iter().chain(derived).min_by_key(|option| option.cost)?;
            shape.fill(&mut partition.motion, best.motion);
            shape.fill(&mut partition.derived, best.derived);
            total += best.cost;
        }
        let same = partition.motion == [partition.motion[0]; 4];
        (!same).then_some((partition, total))
    }

    fn direct_quadrants(&self, prediction: &[u8; MB * MB], motion: &[Motion; 4]) -> [Offer; 4] {
        std::array::from_fn(|index| {
            let shape = Shape::Quadrant(index as u8);
            let (left, top, _) = shape.rect();
            let at = top as usize * MB + left as usize;
            let differences = satd((&self.source.luma[at..], MB), (&prediction[at..], MB), shape.size());
            Offer {
                motion: motion[index],
                cost: differences + DIRECT_QUADRANT_BITS * self.motion_bit,
                derived: true,
            }
        })
    }

    pub(super) fn inter_b(&self) -> Choice {
        let motion = self.setting.around.direct(self.resting);
        let allowed = motion.iter().all(|motion| {
            motion
                .sources()
                .all(|(list, ref_idx, vector)| self.search(list, ref_idx).allows(vector))
        });
        let mut best: Option<Trial> = allowed
            .then(|| self.try_partition(Partition::of(Split::Direct, motion), f32::INFINITY))
            .flatten();
        if let Some(trial) = &best
            && trial.mb.is_skipped(&self.setting)
            && trial.cost < SKIP_BITS * self.effort.skip * self.bit
        {
            return self.finish(trial);
        }
        let direct = best
            .as_ref()
            .map(|trial| self.direct_quadrants(&trial.prediction.luma, &motion));
        let mut differences = direct
            .iter()
            .map(|quadrants| quadrants.iter().map(|option| option.cost).sum())
            .min()
            .unwrap_or(u32::MAX);
        // a macroblock that needs no levels is only worth more trials when others leave smaller differences
        let limit = if best.as_ref().is_some_and(|trial| trial.mb.is_skipped(&self.setting)) {
            differences
        } else {
            u32::MAX
        };
        let mut consider = |partition: Partition| {
            let limit = best.as_ref().map_or(f32::INFINITY, |trial| trial.cost);
            if let Some(trial) = self.try_partition(partition, limit) {
                best = Some(trial);
            }
        };
        let sides = LISTS.map(|list| self.side(list));
        let mut whole = self.part(&sides, Shape::Whole, &[Motion::NONE; 4]);
        whole.sort_by_key(|option| option.cost);
        let least = whole[0].cost;
        differences = differences.min(least);
        if least >= limit {
            return self.or_intra(best, differences);
        }
        consider(Partition::whole(whole[0].motion));
        if self.effort.has_second && whole[1].cost < limit.min(least + least / SECOND_SHARE) {
            consider(Partition::whole(whole[1].motion));
        }
        let mut splits = Vec::with_capacity(SHAPES);
        for split in self.splits() {
            if let Some((partition, cost)) = self.split_b(&sides, split, direct.as_ref())
                && cost < limit.min((least as f32 * (1.0 + self.effort.split_slack)) as u32)
            {
                differences = differences.min(cost);
                splits.push((cost, partition));
            }
        }
        splits.sort_by_key(|&(cost, _)| cost);
        for (_, partition) in splits.into_iter().take(self.effort.splits) {
            consider(partition);
        }
        self.or_intra(best, differences)
    }
}
