//! The division of a superblock into blocks, chosen by the costs of the ways to code it.

use super::{
    block::Coder,
    cdf::CdfContext,
    evaluate::Hints,
    pixel::Pixel,
    shape::Shape,
    symbols::{Price, Sink},
    syntax::{
        Leaf, Mode, Partition, SMALLEST_SIDE, Tree, put, write_coefficients, write_mode, write_partition, write_skip,
        write_transforms,
    },
};

/// The division into halves is not looked at where the one into quarters costs less than this part of the whole block.
const CLEAR_GAIN: f32 = 0.95;

type Place = (usize, usize);

impl Partition {
    fn shape(self, side: u8) -> Shape {
        match self {
            Self::None => Shape::square(side),
            Self::Rows => Shape::new(side, side - 1),
            Self::Columns => Shape::new(side - 1, side),
            Self::Split => Shape::square(side - 1),
        }
    }
}

impl<S: Pixel> Coder<'_, S> {
    /// Where the parts of a division are; those outside of the picture are left out.
    fn parts(&self, (x, y): Place, side: u8, partition: Partition) -> Vec<Place> {
        let half = 1 << (side - 1);
        let offsets: &[Place] = match partition {
            Partition::None => &[(0, 0)],
            Partition::Rows => &[(0, 0), (0, half)],
            Partition::Columns => &[(0, 0), (half, 0)],
            Partition::Split => &[(0, 0), (half, 0), (0, half), (half, half)],
        };
        offsets
            .iter()
            .map(|offset| (x + offset.0, y + offset.1))
            .filter(|&(x, y)| x < self.grid.columns && y < self.grid.rows)
            .collect()
    }

    fn fits(&self, (x, y): Place, shape: Shape) -> bool {
        x + shape.columns() <= self.grid.columns && y + shape.rows() <= self.grid.rows
    }

    fn partition_cost(&mut self, (x, y): Place, side: u8, partition: Partition) -> f32 {
        let mut price = Price::default();
        write_partition(&mut price, &mut self.cdf, &self.grid, (x, y, side), partition);
        self.task.cost(price.total)
    }

    /// Chooses the division of a square and leaves its reconstruction as chosen, if one costs less than `limit`.
    pub fn plan(&mut self, place: Place, side: u8, hints: Hints, limit: f32) -> Option<(f32, Tree)> {
        let mut hints = hints;
        let (mut best_cost, mut best) = (limit, None);
        let mut whole = f32::INFINITY;
        if self.fits(place, Shape::square(side))
            && let Some(choice) = self.choose(place, Shape::square(side), &mut hints)
        {
            whole = choice.cost + self.partition_cost(place, side, Partition::None);
            let effort = &self.task.effort;
            let cheap_bits = if side == SMALLEST_SIDE + 1 {
                effort.cheap_small_bits
            } else {
                effort.cheap_bits
            };
            let is_cheap = whole < self.task.lambda * cheap_bits;
            let is_enough = side == SMALLEST_SIDE || is_cheap || !choice.leaf.is_intra() && choice.leaf.is_skipped();
            if whole < best_cost {
                (best_cost, best) = (whole, Some(Tree::Leaf(choice.leaf)));
            }
            if is_enough {
                return best.map(|tree| {
                    self.repeat(&tree);
                    (best_cost, tree)
                });
            }
        }
        let mut is_current = false;
        let split = if side > SMALLEST_SIDE {
            self.try_split(place, side, &hints, best_cost)
        } else {
            None
        };
        let mut are_halves_likely = true;
        if let Some((cost, tree)) = split {
            are_halves_likely = cost > whole * CLEAR_GAIN || whole.is_infinite();
            (best_cost, best) = (cost, Some(tree));
            is_current = true;
        }
        let has_halves = self.task.effort.has_halves || whole.is_infinite();
        for partition in [Partition::Rows, Partition::Columns] {
            if are_halves_likely && has_halves && side > SMALLEST_SIDE {
                if let Some((cost, tree)) = self.try_halves(place, side, partition, &hints, best_cost) {
                    (best_cost, best) = (cost, Some(tree));
                    is_current = true;
                } else {
                    is_current = false;
                }
            }
        }
        let tree = best?;
        if !is_current {
            self.repeat(&tree);
        }
        Some((best_cost, tree))
    }

    fn try_split(&mut self, place: Place, side: u8, hints: &Hints, limit: f32) -> Option<(f32, Tree)> {
        let mut cost = self.partition_cost(place, side, Partition::Split);
        let mut trees = Vec::with_capacity(4);
        for at in self.parts(place, side, Partition::Split) {
            let (part, tree) = self.plan(at, side - 1, *hints, limit - cost)?;
            cost += part;
            trees.push(tree);
        }
        (cost < limit).then_some((cost, Tree::Parts(Partition::Split, trees)))
    }

    /// Chooses and reconstructs the halves of a square one after the other.
    fn try_halves(
        &mut self,
        place: Place,
        side: u8,
        partition: Partition,
        hints: &Hints,
        limit: f32,
    ) -> Option<(f32, Tree)> {
        let shape = partition.shape(side);
        let parts = self.parts(place, side, partition);
        let is_whole = parts.len() == 2;
        let (half, end) = (1 << (side - 1), 1 << side);
        // a single half is only possible where the other one is outside, and the direction across must be inside
        let (inside_columns, inside_rows) = (place.0 + half < self.grid.columns, place.1 + half < self.grid.rows);
        let is_allowed = match partition {
            Partition::Rows => inside_columns && (is_whole || !inside_rows),
            _ => inside_rows && (is_whole || !inside_columns),
        };
        if !is_allowed || !parts.iter().all(|&part| self.fits(part, shape)) || end < 4 {
            return None;
        }
        let mut cost = self.partition_cost(place, side, partition);
        let mut trees = Vec::with_capacity(2);
        for at in parts {
            let mut hints = *hints;
            let choice = self.choose(at, shape, &mut hints)?;
            cost += choice.cost;
            if cost >= limit {
                return None;
            }
            self.commit(&choice.leaf);
            trees.push(Tree::Leaf(choice.leaf));
        }
        Some((cost, Tree::Parts(partition, trees)))
    }

    fn repeat(&mut self, tree: &Tree) {
        match tree {
            Tree::Leaf(leaf) => self.commit(leaf),
            Tree::Parts(_, trees) => trees.iter().for_each(|tree| self.repeat(tree)),
        }
    }

    /// Writes a square and leaves its blocks in the grid.
    pub fn write(
        &mut self,
        sink: &mut impl Sink,
        cdf: &mut CdfContext,
        (x, y, side): (usize, usize, u8),
        tree: &Tree,
        has_index: &mut bool,
    ) {
        match tree {
            Tree::Leaf(leaf) => {
                write_partition(sink, cdf, &self.grid, (x, y, side), Partition::None);
                self.write_leaf(sink, cdf, leaf, has_index);
            }
            Tree::Parts(partition, trees) => {
                write_partition(sink, cdf, &self.grid, (x, y, side), *partition);
                for (at, tree) in self.parts((x, y), side, *partition).into_iter().zip(trees) {
                    match tree {
                        Tree::Leaf(leaf) if *partition != Partition::Split => {
                            self.write_leaf(sink, cdf, leaf, has_index);
                        }
                        _ => self.write(sink, cdf, (at.0, at.1, side - 1), tree, has_index),
                    }
                }
            }
        }
    }

    fn write_leaf(&mut self, sink: &mut impl Sink, cdf: &mut CdfContext, leaf: &Leaf, has_index: &mut bool) {
        write_skip(sink, cdf, &self.grid, leaf);
        if !leaf.is_skipped() && !*has_index {
            sink.cdef_index();
            *has_index = true;
        }
        let known = match &leaf.mode {
            Mode::Inter(mode) => Some(self.known((leaf.x, leaf.y), leaf.shape, mode.refs)),
            Mode::Intra(_) => None,
        };
        write_mode(sink, cdf, &self.grid, leaf, known.as_ref(), self.task.rules);
        write_transforms(sink, cdf, &self.grid, leaf);
        if !leaf.is_skipped() {
            write_coefficients(sink, cdf, &self.grid, leaf);
        }
        put(&mut self.grid, leaf);
    }
}
