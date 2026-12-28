//! Levels by rate and distortion: every coefficient takes the cheapest of the levels next to it with the contexts it would be coded in, then
//! groups that cost more than they bring are emptied and the end of the block is chosen.

use crate::{
    decoders::common::with_avx2,
    encoders::hevc::engine::{
        cabac::{Estimate, context},
        residual::{GroupState, LAST_PREFIXES, Shape, hides_sign, prefix_context, split_coordinate},
        scan::{GROUP, GROUP_SIDE, MOST_GROUPS, Occupied, Order, SIGNIFICANCE_CONTEXTS},
    },
};

/// Up to this level it is also tried to drop a coefficient.
const DROPPED_UP_TO: u32 = 2;
/// Smaller exact levels never become a level.
const LEAST: f32 = 0.5;

/// What a level is worth.
#[derive(Clone, Copy, Debug)]
pub struct Scale {
    /// Turns a coefficient into its exact level.
    pub exact: f32,
    /// Squared error in samples of an error of one level.
    pub energy: f32,
}

pub struct Prices<'a> {
    pub rate: &'a Estimate,
    pub lambda: f32,
    /// Context of the flag that says that the block has levels.
    pub coded: usize,
}

impl Prices<'_> {
    /// Weighted bits of a bin.
    #[inline(always)]
    fn of(&self, context: usize, bin: bool) -> f32 {
        self.lambda * self.rate.price(context, bin)
    }

    /// Weighted bits of a level that is not zero, without the flag for that.
    #[inline(always)]
    fn level(&self, state: &GroupState, magnitude: u32, is_luma: bool) -> f32 {
        const SIGN: f32 = 1.0;
        self.lambda * (SIGN + state.level_bits(self.rate, magnitude, is_luma))
    }
}

/// The decisions for one group. All costs contain the squared error.
#[derive(Clone, Copy)]
struct Choice {
    levels: [i16; GROUP],
    costs: [f32; GROUP],
    /// Costs without any level.
    zeros: [f32; GROUP],
    /// Costs of the flags that say that a level is not zero.
    flags: [f32; GROUP],
    /// Of the flag of the group.
    flag: f32,
    zero: f32,
    has_levels: bool,
    /// Whether the group coded before this one has a level above one.
    after_above_1: bool,
    neighbours: usize,
}

const NOTHING: Choice = Choice {
    levels: [0; GROUP],
    costs: [0.0; GROUP],
    zeros: [0.0; GROUP],
    flags: [0.0; GROUP],
    flag: 0.0,
    zero: 0.0,
    has_levels: false,
    after_above_1: false,
    neighbours: 0,
};

impl Choice {
    fn clear(&mut self) {
        self.levels = [0; GROUP];
        self.costs = self.zeros;
        self.has_levels = false;
    }

    fn cost(&self) -> f32 {
        if self.has_levels {
            self.flag + self.costs.iter().sum::<f32>()
        } else {
            self.flag + self.zero
        }
    }
}

/// Memory for the decisions of a block, used again and again.
pub struct Room(Box<[Choice; MOST_GROUPS]>);

impl Room {
    pub fn new() -> Self {
        Self(Box::new([NOTHING; MOST_GROUPS]))
    }
}

/// Writes the levels of `raw` coefficients into `levels`, which holds zeros. Returns the bits of the block with its flag, without the
/// adaptation of contexts inside of it, or nothing when no level is left.
pub fn choose_levels(
    raw: &[i16],
    shape: Shape,
    scale: Scale,
    prices: &Prices,
    room: &mut Room,
    levels: &mut [i16],
) -> Option<f32> {
    with_avx2!(
        choose_any(
            raw: &[i16],
            shape: Shape,
            scale: Scale,
            prices: &Prices,
            room: &mut Room,
            levels: &mut [i16],
        ) -> Option<f32>
    )
}

#[inline(always)]
fn choose_any(
    raw: &[i16],
    shape: Shape,
    scale: Scale,
    prices: &Prices,
    room: &mut Room,
    levels: &mut [i16],
) -> Option<f32> {
    match shape.log2_side {
        2 => choose::<1>(raw, shape, scale, prices, room, levels),
        3 => choose::<4>(raw, shape, scale, prices, room, levels),
        4 => choose::<16>(raw, shape, scale, prices, room, levels),
        _ => choose::<64>(raw, shape, scale, prices, room, levels),
    }
}

/// Whether the groups, by their place in rows, may get a level.
#[inline(always)]
fn promising<const GROUPS: usize>(raw: &[i16], log2_side: usize, least: i16) -> [bool; GROUPS] {
    let side = 1 << log2_side;
    let mut promising = [false; GROUPS];
    let rows = raw
        .chunks_exact(side * GROUP_SIDE)
        .zip(promising.chunks_exact_mut(side / GROUP_SIDE));
    for (rows, promising) in rows {
        for row in rows.chunks_exact(side) {
            for (raw, promising) in row.as_chunks::<GROUP_SIDE>().0.iter().zip(promising.iter_mut()) {
                *promising |= raw
                    .iter()
                    .fold(false, |any, &raw| any || (raw >= least) || (raw <= -least));
            }
        }
    }
    promising
}

#[inline(always)]
fn choose<const GROUPS: usize>(
    raw: &[i16],
    shape: Shape,
    scale: Scale,
    prices: &Prices,
    Room(choices): &mut Room,
    levels: &mut [i16],
) -> Option<f32> {
    let Shape {
        log2_side,
        is_luma,
        scan,
    } = shape;
    let order = Order::of(log2_side, scan);
    let least = (LEAST / scale.exact).ceil().min(f32::from(i16::MAX)) as i16;
    let promising = promising::<GROUPS>(raw, log2_side, least);
    let is_promising = |group: usize| {
        let (across, down) = order.groups[group];
        promising[usize::from(down) << (log2_side - 2) | usize::from(across)]
    };
    let last_group = (0..GROUPS).rev().find(|&group| is_promising(group))?;
    let mut occupied = Occupied::default();
    let mut after_above_1 = false;
    for group in (0..=last_group).rev() {
        let at = order.groups[group];
        let neighbours = occupied.neighbours(at);
        let has_flag = group > 0 && group < last_group;
        let context = context::CODED_GROUP + usize::from(neighbours > 0) + if is_luma { 0 } else { 2 };
        let choice = &mut choices[group];
        *choice = NOTHING;
        let indices: &[u16; GROUP] = order.indices[group * GROUP..].first_chunk().expect("a whole group");
        let mut exact = [0.0; GROUP];
        for ((exact, zero), &index) in exact.iter_mut().zip(&mut choice.zeros).zip(indices) {
            *exact = f32::from(raw[usize::from(index)].unsigned_abs()) * scale.exact;
            *zero = *exact * *exact * scale.energy;
        }
        choice.zero = choice.zeros.iter().sum();
        if has_flag {
            choice.flag = prices.of(context, false);
            if !is_promising(group) {
                continue;
            }
        }
        (choice.after_above_1, choice.neighbours) = (after_above_1, neighbours);
        let mut state = GroupState::new(group, is_luma, after_above_1);
        let base = context::SIGNIFICANT + order.significance_base(group, is_luma);
        let pattern = &order.patterns[neighbours];
        let end = if group == last_group {
            exact
                .iter()
                .rposition(|&exact| exact >= LEAST)
                .map_or(0, |last| last + 1)
        } else {
            GROUP
        };
        let has_first = group == 0;
        // the contexts of a group are few, except for the smallest blocks
        let absent: [f32; SIGNIFICANCE_CONTEXTS] = std::array::from_fn(|index| prices.of(base + index, false));
        for place in 0..GROUP {
            let is_coded = place < end;
            choice.costs[place] = choice.zeros[place]
                + if is_coded {
                    absent[usize::from(pattern[place])]
                } else {
                    0.0
                };
        }
        if has_first && end > 0 {
            let context = context::SIGNIFICANT + Order::first_significance(is_luma);
            choice.costs[0] = choice.zeros[0] + prices.of(context, false);
        }
        let mut open = exact
            .iter()
            .take(end)
            .enumerate()
            .fold(0_u32, |open, (place, &exact)| open | u32::from(exact >= LEAST) << place);
        while open > 0 {
            let place = open.ilog2() as usize;
            open &= !(1 << place);
            let context = if place == 0 && has_first {
                context::SIGNIFICANT + Order::first_significance(is_luma)
            } else {
                base + usize::from(pattern[place])
            };
            let nearest = (exact[place] + LEAST) as u32;
            choice.flags[place] = prices.of(context, true);
            let mut best = (
                if nearest > DROPPED_UP_TO {
                    f32::INFINITY
                } else {
                    choice.costs[place]
                },
                0,
            );
            for magnitude in [nearest, nearest - 1] {
                if magnitude > 0 {
                    let error = exact[place] - magnitude as f32;
                    let cost =
                        error * error * scale.energy + choice.flags[place] + prices.level(&state, magnitude, is_luma);
                    if cost < best.0 {
                        best = (cost, magnitude);
                    }
                }
            }
            (choice.costs[place], choice.levels[place]) = (best.0, best.1 as i16);
            if best.1 > 0 {
                state.push(best.1);
            }
        }
        choice.has_levels = !state.is_empty();
        if has_flag && choice.has_levels {
            let present = prices.of(context, true);
            if choice.zero + choice.flag < choice.costs.iter().sum::<f32>() + present {
                choice.clear();
            } else {
                choice.flag = present;
            }
        }
        if choice.has_levels {
            after_above_1 = state.has_above_1();
        } else if !has_flag {
            // the flags of a first or last group without levels are coded all the same
            choice.zero = choice.costs.iter().sum();
        }
        if choice.has_levels || !has_flag {
            occupied.insert(at);
        }
    }
    let end = last_level(&choices[..=last_group], order, prices, is_luma)?;
    let (last_group, last_place) = (end.at / GROUP, end.at % GROUP);
    let mut squared_error = 0.0;
    let mut hiding = 0.0;
    for (group, choice) in choices.iter_mut().enumerate().take(last_group + 1) {
        let indices: &[u16; GROUP] = order.indices[group * GROUP..].first_chunk().expect("a whole group");
        if group == last_group {
            choice.levels[last_place + 1..].fill(0);
        }
        let mut values = [0; GROUP];
        let mut exact = [0.0; GROUP];
        for ((value, exact), &index) in values.iter_mut().zip(&mut exact).zip(indices) {
            *value = raw[usize::from(index)];
            *exact = f32::from(value.unsigned_abs()) * scale.exact;
        }
        let count = if group == last_group { last_place + 1 } else { GROUP };
        for (&exact, &level) in exact.iter().zip(&choice.levels).take(count) {
            let error = exact - f32::from(level);
            squared_error += error * error * scale.energy;
        }
        let present = choice
            .levels
            .iter()
            .enumerate()
            .fold(0_u32, |present, (place, &level)| {
                present | u32::from(level > 0) << place
            });
        if present > 0 {
            let (first, last) = (present.trailing_zeros() as usize, present.ilog2() as usize);
            if hides_sign(first, last) {
                hiding -= 1.0;
                let is_odd = choice.levels.iter().sum::<i16>() & 1 != 0;
                if is_odd != (values[first] < 0) {
                    hiding += change_parity(
                        choice,
                        &exact,
                        (first, last),
                        &Place { group, order, is_luma },
                        scale,
                        prices,
                    );
                }
            }
            for ((&index, &level), &raw) in indices.iter().zip(&choice.levels).zip(&values) {
                levels[usize::from(index)] = if raw < 0 { -level } else { level };
            }
        }
    }
    Some((end.cost - squared_error) / prices.lambda + hiding)
}

struct Place<'a> {
    group: usize,
    order: &'a Order,
    is_luma: bool,
}

/// Changes a level of a group by one where that costs least, keeping the first and the last one. Returns the bits that this adds.
#[inline(always)]
fn change_parity(
    choice: &mut Choice,
    exact: &[f32; GROUP],
    (first, last): (usize, usize),
    at: &Place,
    scale: Scale,
    prices: &Prices,
) -> f32 {
    let &Place { group, order, is_luma } = at;
    let base = context::SIGNIFICANT + order.significance_base(group, is_luma);
    let pattern = &order.patterns[choice.neighbours];
    let mut state = GroupState::new(group, is_luma, choice.after_above_1);
    let mut best = (f32::INFINITY, first, 0, 0.0);
    for place in (first..=last).rev() {
        let level = choice.levels[place];
        let is_end = place == first || place == last;
        let present = if is_end {
            0.0
        } else {
            let context = if place == 0 && group == 0 {
                context::SIGNIFICANT + Order::first_significance(is_luma)
            } else {
                base + usize::from(pattern[place])
            };
            prices.of(context, true) - prices.of(context, false)
        };
        let price = |level: i16| {
            if level == 0 {
                0.0
            } else {
                present + prices.level(&state, level as u32, is_luma)
            }
        };
        let error = |level: i16| (exact[place] - f32::from(level)).powi(2) * scale.energy;
        let nearer = if exact[place] > f32::from(level) {
            level + 1
        } else {
            level - 1
        };
        if nearer > 0 || nearer == 0 && !is_end {
            let bits = price(nearer) - price(level);
            let cost = error(nearer) - error(level) + bits;
            if cost < best.0 {
                best = (cost, place, nearer, bits);
            }
        }
        if level > 0 {
            state.push(level as u32);
        }
    }
    let (cost, place, level, bits) = best;
    if cost == f32::INFINITY {
        // nothing is nearer by one step: go up, which is always possible
        choice.levels[first] += 1;
        return 1.0;
    }
    choice.levels[place] = level;
    bits / prices.lambda
}

/// The end of a block and its cost, without the squared error of what is behind it.
struct End {
    at: usize,
    cost: f32,
}

/// Where the block had best end. It ends at the latest behind the last level above one.
#[inline(always)]
fn last_level(choices: &[Choice], order: &Order, prices: &Prices, is_luma: bool) -> Option<End> {
    let by_prefix = last_prices(prices, order.log2_side, is_luma);
    let price = |coordinate: usize, by_prefix: &[f32; LAST_PREFIXES]| {
        let (prefix, _, suffix) = split_coordinate(coordinate);
        by_prefix[prefix] + prices.lambda * suffix as f32
    };
    let present = prices.of(prices.coded, true);
    let mut head: f32 = choices.iter().map(Choice::cost).sum();
    // costs less those of the block without levels
    let zero = |choice: &Choice| choice.zeros.iter().sum::<f32>();
    let mut behind: f32 = 0.0;
    let nothing: f32 = choices.iter().map(zero).sum::<f32>() + prices.of(prices.coded, false);
    let mut best = nothing;
    let mut found = None;
    'groups: for (group, choice) in choices.iter().enumerate().rev() {
        if !choice.has_levels {
            head -= choice.cost();
            behind += zero(choice);
            continue;
        }
        head -= choice.flag;
        for place in (0..GROUP).rev() {
            if choice.levels[place] > 0 {
                let (x, y) = order.coordinates(group, place);
                let cost = head - choice.flags[place] + price(x, &by_prefix[0]) + price(y, &by_prefix[1]) + present;
                if cost + behind < best {
                    best = cost + behind;
                    found = Some(End {
                        at: group * GROUP + place,
                        cost,
                    });
                }
                if choice.levels[place] > 1 {
                    break 'groups;
                }
            }
            head -= choice.costs[place];
            behind += choice.zeros[place];
        }
    }
    found
}

/// Weighted bits of the prefixes of the column and the row of the last level.
#[inline(always)]
fn last_prices(prices: &Prices, log2_side: usize, is_luma: bool) -> [[f32; LAST_PREFIXES]; 2] {
    let mut by_prefix = [[0_f32; LAST_PREFIXES]; 2];
    let longest = 2 * log2_side - 1;
    for (by_prefix, first) in by_prefix.iter_mut().zip([context::LAST_X, context::LAST_Y]) {
        let mut before = 0.0;
        for (prefix, price) in by_prefix.iter_mut().enumerate().take(longest + 1) {
            *price = before;
            if prefix < longest {
                let context = first + prefix_context(prefix, log2_side, is_luma);
                *price += prices.of(context, false);
                before += prices.of(context, true);
            }
        }
    }
    by_prefix
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::hevc::engine::{
        cabac::{BinSink, Cabac},
        residual::write_residual,
        scan::Scan,
    };

    /// Counts bins at the prices from before the first one.
    struct Fixed<'a> {
        rate: &'a Estimate,
        bits: f32,
    }

    impl BinSink for Fixed<'_> {
        fn bin(&mut self, context: usize, bin: bool) {
            self.bits += self.rate.price(context, bin);
        }

        fn bypass_bits(&mut self, _: u32, count: u32) {
            self.bits += count as f32;
        }
    }

    #[test]
    fn bits_are_those_that_are_written() {
        let rate = Cabac::new(Vec::new(), 30, 1).estimate();
        let mut state = 1_u32;
        let mut random = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 16) as i16
        };
        let mut room = Room::new();
        let (mut written, mut found) = (0.0, 0.0);
        for round in 0..400 {
            let log2_side = 2 + round % 4;
            for (is_luma, scan) in [
                (true, Scan::Diagonal),
                (false, Scan::Diagonal),
                (true, Scan::Horizontal),
                (false, Scan::Vertical),
            ] {
                if scan != Scan::Diagonal && log2_side > 3 {
                    continue;
                }
                let raw: Vec<i16> = (0..1 << (2 * log2_side))
                    .map(|_| random() / (1 + (random() & 0xFF)))
                    .collect();
                let shape = Shape {
                    log2_side,
                    is_luma,
                    scan,
                };
                let prices = Prices {
                    rate: &rate,
                    lambda: 100.0,
                    coded: context::LUMA_RESIDUAL,
                };
                let scale = Scale {
                    exact: 0.01,
                    energy: 400.0,
                };
                let mut levels = vec![0; raw.len()];
                let bits = choose_levels(&raw, shape, scale, &prices, &mut room, &mut levels);
                assert_eq!(bits.is_some(), levels.iter().any(|&level| level != 0));
                let Some(bits) = bits else { continue };
                let mut sink = Fixed {
                    rate: &rate,
                    bits: rate.price(context::LUMA_RESIDUAL, true),
                };
                write_residual(&mut sink, &levels, shape);
                // levels behind one that was changed for the parity may get other contexts
                assert!(
                    (sink.bits - bits).abs() < 0.1 * bits + 2.0,
                    "{shape:?} {} {bits}",
                    sink.bits
                );
                written += sink.bits;
                found += bits;
            }
        }
        assert!((written - found).abs() < 0.01 * written, "{written} {found}");
    }
}
