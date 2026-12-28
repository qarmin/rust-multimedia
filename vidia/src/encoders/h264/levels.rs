//! Quantisation by rate and distortion: among the levels next to the exact ones, those with the smallest sum of squared error and weighted price
//! are found over the whole block, where the prices follow the contexts of CABAC (9.3.3.1.3 of ITU-T H.264).

use std::sync::LazyLock;

use wide::f32x4;

use super::{
    cabac::{Category, Contexts, LEVEL_CONTEXT_ONE, LEVEL_PREFIX_MAX, ctx, level_context_more, position_context},
    tables::small::{LAST_8X8, SIGNIFICANT_8X8},
    transform::{self, ZIGZAG},
    transform8::{self, ZIGZAG8},
};

const QUANTISERS: usize = 52;
/// States of the coder of levels: none coded yet, one to three ones, then by the count of larger levels.
const NODES: usize = 8;
/// Exact levels below this end as zero nearly always.
const LOWEST: f32 = 0.62;
/// The level below the nearest one is tried when the exact one is at least this far down.
const WORTH_LESS: f32 = 0.2;
/// By node, those that `LEVEL_AFTER_ONE` and `LEVEL_AFTER_MORE` lead from to it; the first one is that of the last level.
const SOURCES_OF_ONE: [&[usize]; NODES] = [&[], &[0], &[1], &[2, 3], &[4], &[5], &[6], &[7]];
const SOURCES_OF_MORE: [&[usize]; NODES] = [&[], &[], &[], &[], &[0, 1, 2, 3], &[4], &[5], &[6, 7]];
const HADAMARD_WEIGHT: f32 = 1.0 / 64.0;

/// What turns coefficients into levels, in the order of the scan: the factor, and the squared error of a difference of one level in samples.
pub(super) struct Scale<const N: usize> {
    factors: [f32; N],
    weights: [f32; N],
}

impl<const N: usize> Scale<N> {
    /// `position` gives the step of a coefficient and one over the squared length of its base function.
    fn new(position: impl Fn(usize) -> (f32, f32)) -> Self {
        let all: [(f32, f32); N] = std::array::from_fn(position);
        Self {
            factors: all.map(|(step, _)| 1.0 / step),
            weights: all.map(|(step, share)| step * step * share),
        }
    }

    /// Exact levels of coefficients in the order of the block.
    pub(super) fn levels(&self, coefficients: &[i32; N], scan: &[usize; N]) -> [f32; N] {
        let scanned: [i32; N] = std::array::from_fn(|index| coefficients[scan[index] % N]);
        std::array::from_fn(|index| scanned[index] as f32 * self.factors[index])
    }
}

pub(super) struct Quantiser {
    pub(super) luma: Scale<16>,
    pub(super) luma8: Scale<64>,
    /// For the Hadamard transforms of the DC coefficients of luma (in units of half of their sums) and of chroma.
    pub(super) dc: Scale<16>,
    pub(super) chroma_dc: Scale<4>,
}

impl Quantiser {
    fn new(qp: usize) -> Self {
        let (rest, doubled) = (qp % 6, f64::from(1 << (qp / 6)));
        // a level restores to the base function times its scale, a coefficient is the function times its norm
        let step4 = |class: usize| {
            let scale = f64::from(transform::SCALES[rest][class]);
            (transform::NORMS[class] * scale * doubled / 64.0) as f32
        };
        let dc = (2.0 * step4(0), HADAMARD_WEIGHT);
        Self {
            luma: Scale::new(|index| {
                let class = transform::CLASSES[ZIGZAG[index]];
                (step4(class), [1.0 / 16.0, 1.0 / 100.0, 1.0 / 40.0][class])
            }),
            luma8: Scale::new(|index| {
                let position = transform8::position(ZIGZAG8[index]);
                let norm = transform8::norm(position);
                let step = norm * f64::from(transform8::level_scale(rest, position)) * doubled / 256.0;
                (step as f32, 1.0 / norm as f32)
            }),
            dc: Scale::new(|_| dc),
            chroma_dc: Scale::new(|_| dc),
        }
    }

    pub(super) fn of(qp: i32) -> &'static Self {
        static ALL: LazyLock<Vec<Quantiser>> = LazyLock::new(|| (0..QUANTISERS).map(Quantiser::new).collect());
        &ALL[qp as usize]
    }
}

/// Prices of the level map and the levels of one category of blocks, in units of squared error.
pub(super) struct Prices {
    /// By position: what a level costs more than a zero when it is not the last one, and what the last one costs.
    positions: [[f32; 2]; 64],
    /// Sums of the prices of zeros at all positions before.
    zeros: [f32; 65],
    /// By level, from one on; the last one without what follows its prefix.
    levels: [Costs; LEVEL_PREFIX_MAX as usize + 1],
    bit: f32,
    count: usize,
}

impl Prices {
    fn new(
        contexts: &Contexts,
        bit: f32,
        count: usize,
        category: Option<Category>,
        position: impl Fn(usize) -> (usize, usize),
    ) -> Self {
        let (mut positions, mut zeros) = ([[0.0; 2]; 64], [0.0; 65]);
        // the last position is known to hold a level when it is reached
        for index in 0..count - 1 {
            let (significant, last) = position(index);
            let absent = contexts.price(significant, false);
            let present = contexts.price(significant, true);
            positions[index] = [
                (present + contexts.price(last, false) - absent) * bit,
                (present + contexts.price(last, true)) * bit,
            ];
            zeros[index + 1] = zeros[index] + absent * bit;
        }
        zeros[count] = zeros[count - 1];
        let base = category.map_or(ctx::LEVEL_8X8, |category| ctx::LEVEL[category as usize]);
        let one = |node: usize| base + LEVEL_CONTEXT_ONE[node];
        let more = |node: usize| base + level_context_more(category, node);
        let at = |context: usize, value: bool| contexts.price(context, value) * bit;
        let mut levels = [[[0.0; NODES / 2]; 2]; LEVEL_PREFIX_MAX as usize + 1];
        for node in 0..NODES {
            let (one, more) = (one(node), more(node));
            let (half, node) = (node / 4, node % 4);
            let (step, end) = (at(more, true), at(more, false));
            let mut steps = bit + at(one, true);
            levels[0][half][node] = bit + at(one, false);
            for prices in &mut levels[1..LEVEL_PREFIX_MAX as usize] {
                prices[half][node] = steps + end;
                steps += step;
            }
            levels[LEVEL_PREFIX_MAX as usize][half][node] = steps;
        }
        Self {
            positions,
            zeros,
            levels: levels.map(|halves| halves.map(f32x4::from_array)),
            bit,
            count,
        }
    }

    /// `bit` is the squared error that one bit is worth, `count` the number of coefficients of a block.
    pub(super) fn of_category(contexts: &Contexts, bit: f32, count: usize, category: Category) -> Self {
        Self::new(contexts, bit, count, Some(category), |index| {
            let increment = position_context(category, index);
            (
                ctx::SIGNIFICANT[category as usize] + increment,
                ctx::LAST[category as usize] + increment,
            )
        })
    }

    pub(super) fn of_8x8(contexts: &Contexts, bit: f32) -> Self {
        Self::new(contexts, bit, 64, None, |index| {
            (
                ctx::SIGNIFICANT_8X8 + usize::from(SIGNIFICANT_8X8[index]),
                ctx::LAST_8X8 + usize::from(LAST_8X8[index]),
            )
        })
    }

    /// Prices of a level at every node.
    #[inline]
    fn level(&self, level: i32) -> Costs {
        let [low, high] = self.levels[(level - 1).min(LEVEL_PREFIX_MAX) as usize];
        if level <= LEVEL_PREFIX_MAX {
            return [low, high];
        }
        let escaped = (level - LEVEL_PREFIX_MAX) as u32;
        let suffix = f32x4::splat((2 * escaped.ilog2() + 1) as f32 * self.bit);
        [low + suffix, high + suffix]
    }

    /// Finds the levels for the exact ones, both in the order of the scan from `skipped` on, and returns the change of the cost against a block
    /// without levels: the squared error it takes away and the prices it adds. `None` when no level is worth a try.
    pub(super) fn choose<const N: usize>(
        &self,
        scale: &Scale<N>,
        exact: &[f32; N],
        skipped: usize,
        out: &mut [i16],
    ) -> Option<f32> {
        out.fill(0);
        let exact = &exact[skipped..];
        let weights = &scale.weights[skipped..];
        let top = exact[..self.count].iter().rposition(|value| value.abs() >= LOWEST)?;
        let mut steps = [Step::NONE; N];
        let mut count = 0;
        // costs of the nodes, apart from the zeros, which all of them share
        let mut costs = UNREACHED;
        for position in (0..=top).rev() {
            let value = exact[position].abs();
            let nearest = (value + 0.5) as i32;
            if nearest == 0 {
                continue;
            }
            let [present, last] = self.positions[position];
            let zeros = self.zeros[top + 1] - self.zeros[position];
            let gain = |level: i32| {
                let error = value - level as f32;
                (error * error - value * value) * weights[position]
            };
            let step = &mut steps[count];
            count += 1;
            *step = Step {
                position: position as u8,
                nearest: nearest as i16,
                beginning: last - present - zeros,
                before: costs,
                ..Step::NONE
            };
            let after = extend(
                &costs,
                &self.level(nearest),
                step.beginning,
                gain(nearest) + present,
                nearest,
            );
            let mut next = costs;
            step.taken[0] = take_smaller(&mut next, &after);
            if nearest > 1 && nearest as f32 - value > WORTH_LESS {
                let level = nearest - 1;
                let after = extend(&costs, &self.level(level), step.beginning, gain(level) + present, level);
                step.taken[1] = take_smaller(&mut next, &after);
            }
            costs = next;
        }
        let costs = nodes(&costs);
        let mut node = (0..NODES).min_by(|&a, &b| costs[a].total_cmp(&costs[b]))?;
        let cost = costs[node] + self.zeros[top + 1];
        for step in steps[..count].iter().rev() {
            let [nearest, below] = step.taken.map(|taken| taken >> node & 1 == 1);
            if !nearest && !below {
                continue;
            }
            let level = step.nearest - i16::from(below);
            let position = usize::from(step.position);
            out[position] = if exact[position] < 0.0 { -level } else { level };
            let Some(source) = self.source(step, i32::from(level), node) else {
                break;
            };
            node = source;
        }
        Some(cost)
    }

    /// The node from which `level` led to `node`, `None` when it is the last level of the block.
    #[inline]
    fn source(&self, step: &Step, level: i32, node: usize) -> Option<usize> {
        let sources = if level == 1 {
            SOURCES_OF_ONE[node]
        } else {
            SOURCES_OF_MORE[node]
        };
        if let &[only] = sources {
            return (only != 0).then_some(only);
        }
        let (before, prices) = (nodes(&step.before), nodes(&self.level(level)));
        let cost = |from: usize| {
            let before = if from == 0 { step.beginning } else { before[from] };
            before + prices[from]
        };
        let best = sources
            .iter()
            .copied()
            .reduce(|best, from| if cost(from) < cost(best) { from } else { best })?;
        (best != 0).then_some(best)
    }
}

/// By node, in two halves.
type Costs = [f32x4; 2];
const UNREACHED: Costs = [f32x4::splat(f32::INFINITY); 2];

#[inline]
fn nodes(costs: &Costs) -> [f32; NODES] {
    let ([a, b, c, d], [e, f, g, h]) = (costs[0].to_array(), costs[1].to_array());
    [a, b, c, d, e, f, g, h]
}

/// A position that may have a level.
#[derive(Clone, Copy)]
struct Step {
    position: u8,
    /// Nodes for which the nearest level and the one below it are the best choice.
    taken: [u8; 2],
    nearest: i16,
    /// What a last level costs more than others.
    beginning: f32,
    before: Costs,
}

impl Step {
    const NONE: Self = Self {
        position: 0,
        taken: [0; 2],
        nearest: 0,
        beginning: 0.0,
        before: UNREACHED,
    };
}

#[inline]
const fn least(a: f32, b: f32) -> f32 {
    if b < a { b } else { a }
}

/// Costs of the nodes after a level, as `LEVEL_AFTER_ONE` and `LEVEL_AFTER_MORE` lead to them.
#[inline]
fn extend(before: &Costs, prices: &Costs, beginning: f32, common: f32, level: i32) -> Costs {
    let all = f32x4::splat(common);
    let low = before[0] + prices[0] + all;
    let high = before[1] + prices[1] + all;
    let beginning = beginning + common + prices[0].to_array()[0];
    let [_, one, two, three] = low.to_array();
    let none = f32::INFINITY;
    if level == 1 {
        [f32x4::from_array([none, beginning, one, least(two, three)]), high]
    } else {
        let [a, b, c, d] = high.to_array();
        let first = least(least(beginning, one), least(two, three));
        [UNREACHED[0], f32x4::from_array([first, a, b, least(c, d)])]
    }
}

/// Keeps the smaller costs and gives the nodes where they are those of `other`.
#[inline]
fn take_smaller(costs: &mut Costs, other: &Costs) -> u8 {
    let mut taken = 0;
    for (half, (cost, other)) in costs.iter_mut().zip(other).enumerate() {
        let less = other.simd_lt(*cost);
        *cost = less.select(*other, *cost);
        taken |= (less.to_bitmask() as u8) << (4 * half);
    }
    taken
}

/// Squared error in samples when all levels from `skipped` on are left out.
pub(super) fn energy<const N: usize>(scale: &Scale<N>, exact: &[f32; N], skipped: usize) -> f32 {
    let mut sums = [0.0; 4];
    let (values, weights) = (exact.as_chunks::<4>().0, scale.weights.as_chunks::<4>().0);
    for (values, weights) in values.iter().zip(weights) {
        for ((sum, value), weight) in sums.iter_mut().zip(values).zip(weights) {
            *sum += value * value * weight;
        }
    }
    let skipped: f32 = (0..skipped)
        .map(|index| exact[index] * exact[index] * scale.weights[index])
        .sum();
    sums.iter().sum::<f32>() - skipped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::h264::{
        cabac::{Counter, LEVEL_AFTER_MORE, LEVEL_AFTER_ONE, residual},
        transform::{dequantize, forward, inverse},
    };

    fn block(seed: i32) -> [i32; 16] {
        std::array::from_fn(|index| (index as i32 * (37 + seed) + seed * 11) % 61 - 30)
    }

    #[test]
    fn sources_are_the_nodes_that_levels_lead_from() {
        for (sources, after) in [(SOURCES_OF_ONE, LEVEL_AFTER_ONE), (SOURCES_OF_MORE, LEVEL_AFTER_MORE)] {
            for (node, sources) in sources.iter().enumerate() {
                let expected: Vec<usize> = (0..NODES).filter(|&from| after[from] == node).collect();
                assert_eq!(*sources, expected);
            }
        }
    }

    #[test]
    fn cost_is_the_error_and_the_price_of_what_is_written() {
        const BIT: f32 = 40.0;
        let contexts = Contexts::new(26, false, 0);
        let prices = Prices::of_category(&contexts, BIT, 16, Category::Luma);
        let scale = &Quantiser::of(26).luma;
        for seed in 0..50 {
            let residual_block = block(seed);
            let exact = scale.levels(&forward(&residual_block), &ZIGZAG);
            let mut levels = [0; 16];
            let Some(change) = prices.choose(scale, &exact, 0, &mut levels) else {
                panic!("the block has levels")
            };
            let mut counter = Counter::new(&contexts);
            residual(&mut counter, Category::Luma, 0, &levels);
            let bits = counter.bits - contexts.price(0, true);
            let mut raster = [0; 16];
            for (index, &level) in levels.iter().enumerate() {
                raster[ZIGZAG[index]] = i32::from(level);
            }
            let restored = inverse(&dequantize(&raster, 26, 0));
            let error: i32 = residual_block.iter().zip(&restored).map(|(a, b)| (a - b).pow(2)).sum();
            let expected = error as f32 + bits * BIT;
            let found = energy(scale, &exact, 0) + change;
            assert!((expected - found).abs() < 0.03 * expected + 20.0, "{expected} {found}");
        }
    }
}
