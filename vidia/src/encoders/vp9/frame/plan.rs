//! The division of a superblock into blocks, chosen by the costs of the ways to code it.

use super::{Choice, Edges, FrameCoder, Place, Tx, Unit, from_others::Hints};
use crate::encoders::vp9::{
    pixel::Pixel,
    symbols::Recorder,
    types::{BlockSize, Partition},
};

/// A block as it will be written.
pub(super) struct Leaf {
    pub(super) choice: Choice,
    pub(super) blocks: Vec<Tx>,
    /// Of all transform blocks one after the other, each in the order of its scan.
    pub(super) levels: Vec<i32>,
}

pub(super) enum Plan {
    Leaf(Box<Leaf>),
    /// The parts that lie in the picture.
    Divided(Partition, Vec<(Place, Self)>),
}

/// The division into halves is not looked at where the one into quarters costs less than this part of the whole block, nor where one
/// quarter alone costs as much as the whole.
const CLEAR_GAIN: f32 = 0.9;

/// The best division so far.
enum Best {
    /// Nothing below the limit.
    Nothing,
    /// The whole block, not reconstructed yet.
    Whole(Choice),
    Plan(Plan),
}

impl<S: Pixel> FrameCoder<'_, S> {
    /// Where the parts of a division that lie in the picture are.
    fn parts(&self, place: Place, size: BlockSize, partition: Partition) -> Vec<Place> {
        let half = size.columns() / 2;
        let offsets: &[Place] = match partition {
            Partition::None => &[(0, 0)],
            Partition::Horizontal => &[(0, 0), (0, half)],
            Partition::Vertical => &[(0, 0), (half, 0)],
            Partition::Split => &[(0, 0), (half, 0), (0, half), (half, half)],
        };
        offsets
            .iter()
            .map(|offset| (place.0 + offset.0, place.1 + offset.1))
            .filter(|&(column, row)| column < self.columns && row < self.rows)
            .collect()
    }

    /// Chooses the division of a block and leaves its reconstruction and state as chosen, if one costs less than `limit`.
    pub(super) fn plan(&mut self, place: Place, size: BlockSize, hints: Hints, limit: f32) -> (f32, Option<Plan>) {
        let half = size.columns() / 2;
        let has_columns = place.0 + half < self.columns || size == BlockSize::B8x8;
        let has_rows = place.1 + half < self.rows || size == BlockSize::B8x8;
        let before = self.state(place, size);
        let mut best = (limit, Best::Nothing);
        let mut hints = hints;
        if has_rows
            && has_columns
            && let Some(choice) = self.choose(place, size, &mut hints)
        {
            let cost = choice.cost + self.partition_cost(place, size, Partition::None);
            if cost < best.0 {
                best = (cost, Best::Whole(choice));
            }
            let is_cheap = self.effort.is_cheap(cost, self.bit_worth());
            if size == BlockSize::B8x8 || is_cheap || choice.is_inter() && choice.skip {
                return self.settle(place, size, best, &before, true);
            }
        }
        let whole = best.0;
        let split = self.try_split(place, size, hints, best.0);
        let mut is_current = split.is_ok();
        let are_halves_likely = match split {
            Ok((cost, plan)) => {
                best = (cost, Best::Plan(plan));
                cost > whole * CLEAR_GAIN
            }
            Err(done) => done > 0 || whole.is_infinite(),
        };
        for (partition, is_possible) in [(Partition::Horizontal, has_columns), (Partition::Vertical, has_rows)] {
            if is_possible && are_halves_likely && (self.effort.has_halves || whole.is_infinite()) {
                self.set_state(place, size, &before);
                is_current = false;
                if let Some((cost, plan)) = self.try_halves(place, size, partition, hints, best.0) {
                    best = (cost, Best::Plan(plan));
                    is_current = true;
                }
            }
        }
        self.settle(place, size, best, &before, is_current)
    }

    /// Brings the reconstruction and the state to those of the best division.
    fn settle(
        &mut self,
        place: Place,
        size: BlockSize,
        (cost, best): (f32, Best),
        before: &(Vec<Unit>, Edges),
        is_current: bool,
    ) -> (f32, Option<Plan>) {
        if !is_current {
            self.set_state(place, size, before);
        }
        match best {
            Best::Nothing => (cost, None),
            Best::Whole(choice) => {
                self.set_state(place, size, before);
                (cost, Some(Plan::Leaf(Box::new(self.commit(place, size, choice)))))
            }
            Best::Plan(plan) => {
                if !is_current {
                    self.repeat(place, size, &plan);
                }
                (cost, Some(plan))
            }
        }
    }

    fn repeat(&mut self, place: Place, size: BlockSize, plan: &Plan) {
        match plan {
            Plan::Leaf(leaf) => {
                self.commit(place, size, leaf.choice);
            }
            Plan::Divided(partition, parts) => {
                for (at, part) in parts {
                    self.repeat(*at, size.divided(*partition), part);
                }
            }
        }
    }

    /// The division into four with its cost, or how many of its parts it took to cost as much as `limit`.
    fn try_split(&mut self, place: Place, size: BlockSize, hints: Hints, limit: f32) -> Result<(f32, Plan), usize> {
        let mut cost = self.partition_cost(place, size, Partition::Split);
        let divided = size.divided(Partition::Split);
        let mut parts = Vec::new();
        for at in self.parts(place, size, Partition::Split) {
            let (part_cost, plan) = self.plan(at, divided, hints, limit - cost);
            parts.push((at, plan.ok_or(parts.len())?));
            cost += part_cost;
        }
        if cost < limit {
            Ok((cost, Plan::Divided(Partition::Split, parts)))
        } else {
            Err(parts.len())
        }
    }

    /// Chooses and reconstructs the two halves of a block one after the other.
    fn try_halves(
        &mut self,
        place: Place,
        size: BlockSize,
        partition: Partition,
        hints: Hints,
        limit: f32,
    ) -> Option<(f32, Plan)> {
        let mut cost = self.partition_cost(place, size, partition);
        let divided = size.divided(partition);
        let mut parts = Vec::new();
        for at in self.parts(place, size, partition) {
            let choice = self.choose(at, divided, &mut { hints })?;
            cost += choice.cost;
            if cost >= limit {
                return None;
            }
            parts.push((at, Plan::Leaf(Box::new(self.commit(at, divided, choice)))));
        }
        Some((cost, Plan::Divided(partition, parts)))
    }

    /// Records a superblock or a part of it, from the state before it.
    pub(super) fn write_plan(&mut self, place: Place, size: BlockSize, plan: &Plan, symbols: &mut Recorder) {
        match plan {
            Plan::Leaf(leaf) => {
                self.write_partition(symbols, place, size, Partition::None);
                self.write_leaf(place, size, leaf, symbols);
            }
            Plan::Divided(partition, parts) => {
                self.write_partition(symbols, place, size, *partition);
                let divided = size.divided(*partition);
                for (at, part) in parts {
                    match part {
                        Plan::Leaf(leaf) if *partition != Partition::Split => {
                            self.write_leaf(*at, divided, leaf, symbols);
                        }
                        _ => self.write_plan(*at, divided, part, symbols),
                    }
                }
            }
        }
    }

    fn write_leaf(&mut self, place: Place, size: BlockSize, leaf: &Leaf, symbols: &mut Recorder) {
        self.write_block(symbols, place, size, leaf);
        self.set_nonzero(place, size, leaf.choice.skip, &leaf.blocks);
        self.remember(place, size, &leaf.choice);
        self.set_partition_context(place, size);
    }
}
