//! Levels of a transform block, ITU-T H.265 clauses 7.3.8.11, 9.3.3.11 and 9.3.4.2.4 to 9.3.4.2.7.

use crate::encoders::hevc::engine::{
    cabac::{BinSink, Estimate, context},
    scan::{GROUP, GROUP_SIDE, MOST_GROUPS, Occupied, Order, Scan},
};

/// Levels of a group with a flag of their own for being above one.
pub const FLAGGED_ABOVE_1: usize = 8;
const LARGEST_RICE: u32 = 4;
/// Ones of a prefix after which it grows the number of bits behind it.
const LONGEST_RICE_PREFIX: u32 = 3;

/// Places from the first to the last level of a group from which on the sign of the first one is told by the parity of the group, 7.4.9.11.
const HIDING_SPAN: usize = 4;

/// Whether the sign of the first level of a group is hidden, by its first and last place with a level.
pub const fn hides_sign(first: usize, last: usize) -> bool {
    last - first >= HIDING_SPAN
}

/// The kind of block that levels are written for.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    pub log2_side: usize,
    pub is_luma: bool,
    pub scan: Scan,
}

/// The number of prefix values that a coordinate of the last level can have.
pub const LAST_PREFIXES: usize = 10;

/// Prefix of a coordinate of the last level, and value and length of the suffix.
pub const fn split_coordinate(coordinate: usize) -> (usize, u32, u32) {
    if coordinate < 4 {
        return (coordinate, 0, 0);
    }
    let length = coordinate.ilog2() - 1;
    let prefix = 2 * length as usize + (coordinate >> length);
    (prefix, (coordinate & ((1 << length) - 1)) as u32, length)
}

/// Context of a bin of the prefix among those of its coordinate, 9.3.4.2.3.
pub const fn prefix_context(bin: usize, log2_side: usize, is_luma: bool) -> usize {
    if is_luma {
        3 * (log2_side - 2) + ((log2_side - 1) >> 2) + (bin >> ((log2_side + 1) >> 2))
    } else {
        15 + (bin >> (log2_side - 2))
    }
}

/// What the binarization and the contexts of the next level of a group depend on.
#[derive(Clone, Copy)]
pub struct GroupState {
    set: usize,
    /// Of the flag for being above one, in its set; zero after a level above one.
    place: usize,
    count: usize,
    has_above_1: bool,
    rice: u32,
}

impl GroupState {
    /// `after_above_1` tells whether the group with levels before this one had a level above one among the flagged ones.
    pub const fn new(group: usize, is_luma: bool, after_above_1: bool) -> Self {
        Self {
            set: if group > 0 && is_luma { 2 } else { 0 } + after_above_1 as usize,
            place: 1,
            count: 0,
            has_above_1: false,
            rice: 0,
        }
    }

    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub const fn has_above_1(&self) -> bool {
        self.has_above_1
    }

    pub const fn rice(&self) -> u32 {
        self.rice
    }

    /// Context of the flag for being above one, if the next level has it.
    pub fn above_1(&self, is_luma: bool) -> Option<usize> {
        let first = if is_luma { 0 } else { 16 };
        (self.count < FLAGGED_ABOVE_1).then_some(context::ABOVE_1 + first + self.set * 4 + self.place)
    }

    /// Context of the flag for being above two, if the next level has it when it is above one.
    pub fn above_2(&self, is_luma: bool) -> Option<usize> {
        let first = if is_luma { 0 } else { 4 };
        (self.count < FLAGGED_ABOVE_1 && !self.has_above_1).then_some(context::ABOVE_2 + first + self.set)
    }

    /// The least magnitude that needs `coeff_abs_level_remaining`.
    pub const fn base(&self) -> u32 {
        match (self.count < FLAGGED_ABOVE_1, self.has_above_1) {
            (true, false) => 3,
            (true, true) => 2,
            _ => 1,
        }
    }

    /// Bits of a level that is not zero, without the flag for that and the sign.
    #[inline(always)]
    pub fn level_bits(&self, rate: &Estimate, magnitude: u32, is_luma: bool) -> f32 {
        let mut bits = 0.0;
        if let Some(context) = self.above_1(is_luma) {
            bits += rate.price(context, magnitude > 1);
            if magnitude > 1
                && let Some(context) = self.above_2(is_luma)
            {
                bits += rate.price(context, magnitude > 2);
            }
        }
        if let Some(remaining) = magnitude.checked_sub(self.base()) {
            bits += remaining_bits(remaining, self.rice()) as f32;
        }
        bits
    }

    #[inline(always)]
    pub fn push(&mut self, magnitude: u32) {
        if magnitude >= self.base() && magnitude > 3 << self.rice {
            self.rice = (self.rice + 1).min(LARGEST_RICE);
        }
        if self.count < FLAGGED_ABOVE_1 {
            if magnitude > 1 {
                self.place = 0;
                self.has_above_1 = true;
            } else if self.place > 0 {
                self.place = (self.place + 1).min(3);
            }
        }
        self.count += 1;
    }
}

/// Ones of the prefix of a remaining magnitude, and value and length of what follows the zero behind them.
const fn split_remaining(value: u32, rice: u32) -> (u32, u32, u32) {
    let ones = value >> rice;
    if ones <= LONGEST_RICE_PREFIX {
        return (ones, value & ((1 << rice) - 1), rice);
    }
    // from here on every further one doubles the number of values
    let beyond = value - ((LONGEST_RICE_PREFIX - 1) << rice);
    let length = beyond.ilog2();
    (
        LONGEST_RICE_PREFIX + length - rice,
        beyond & ((1 << length) - 1),
        length,
    )
}

pub const fn remaining_bits(value: u32, rice: u32) -> u32 {
    let (ones, _, length) = split_remaining(value, rice);
    ones + 1 + length
}

fn write_remaining(sink: &mut impl BinSink, value: u32, rice: u32) {
    let (ones, rest, length) = split_remaining(value, rice);
    sink.bypass_bits((1 << (ones + 1)) - 2, ones + 1);
    if length > 0 {
        sink.bypass_bits(rest, length);
    }
}

fn write_last(sink: &mut impl BinSink, coordinates: (usize, usize), Shape { log2_side, is_luma, .. }: Shape) {
    let longest = 2 * log2_side - 1;
    let split = [split_coordinate(coordinates.0), split_coordinate(coordinates.1)];
    for (first, (prefix, ..)) in [context::LAST_X, context::LAST_Y].into_iter().zip(split) {
        for bin in 0..longest.min(prefix + 1) {
            sink.bin(first + prefix_context(bin, log2_side, is_luma), bin < prefix);
        }
    }
    for (_, suffix, length) in split {
        if length > 0 {
            sink.bypass_bits(suffix, length);
        }
    }
}

/// Whether the groups have a level, by their place in rows.
#[inline(always)]
fn occupied_groups(levels: &[i16], log2_side: usize) -> [bool; MOST_GROUPS] {
    let mut occupied = [false; MOST_GROUPS];
    let side = 1 << log2_side;
    let groups = side / GROUP_SIDE;
    for (rows, occupied) in levels
        .chunks_exact(side * GROUP_SIDE)
        .zip(occupied.chunks_exact_mut(groups))
    {
        for row in rows.chunks_exact(side) {
            for (levels, occupied) in row.as_chunks::<GROUP_SIDE>().0.iter().zip(occupied.iter_mut()) {
                *occupied |= *levels != [0; GROUP_SIDE];
            }
        }
    }
    occupied
}

/// Writes a block of levels in rows. At least one of them has to differ from zero.
pub fn write_residual(sink: &mut impl BinSink, levels: &[i16], shape: Shape) {
    let Shape {
        log2_side,
        is_luma,
        scan,
    } = shape;
    let order = Order::of(log2_side, scan);
    let filled = occupied_groups(levels, log2_side);
    let groups_across = (1 << log2_side) / GROUP_SIDE;
    let is_filled = |group: usize| {
        let (across, down) = order.groups[group];
        filled[usize::from(down) * groups_across + usize::from(across)]
    };
    let Some(last_group) = (0..order.groups.len()).rev().find(|&group| is_filled(group)) else {
        return;
    };
    let mut occupied = Occupied::default();
    let mut after_above_1 = false;
    for group in (0..=last_group).rev() {
        let at = order.groups[group];
        let neighbours = occupied.neighbours(at);
        let has_flag = group > 0 && group < last_group;
        if has_flag {
            let first = context::CODED_GROUP + if is_luma { 0 } else { 2 };
            sink.bin(first + usize::from(neighbours > 0), is_filled(group));
            if !is_filled(group) {
                continue;
            }
        }
        occupied.insert(at);
        let indices: &[u16; GROUP] = order.indices[group * GROUP..].first_chunk().expect("a whole group");
        let group_levels = indices.map(|index| levels[usize::from(index)]);
        // the last level of the block and that of a group which would be empty without it need no flag
        let mut end = GROUP;
        if group == last_group {
            end = group_levels.iter().rposition(|&level| level != 0).unwrap_or(0);
            write_last(sink, order.coordinates(group, end), shape);
        }
        let mut found = [0_i16; GROUP];
        let mut count = usize::from(end < GROUP);
        if end < GROUP {
            found[0] = group_levels[end];
        }
        let base = context::SIGNIFICANT + order.significance_base(group, is_luma);
        let pattern = &order.patterns[neighbours];
        for place in (0..end).rev() {
            let level = group_levels[place];
            if place > 0 || !has_flag || count > 0 {
                let context = if place == 0 && group == 0 {
                    context::SIGNIFICANT + Order::first_significance(is_luma)
                } else {
                    base + usize::from(pattern[place])
                };
                sink.bin(context, level != 0);
            }
            if level != 0 {
                found[count] = level;
                count += 1;
            }
        }
        if let Some(first) = group_levels.iter().position(|&level| level != 0) {
            let last = group_levels.iter().rposition(|&level| level != 0).unwrap_or(first);
            let start = GroupState::new(group, is_luma, after_above_1);
            after_above_1 = write_levels(sink, &found[..count], start, is_luma, hides_sign(first, last));
        }
    }
}

/// Writes the levels of a group that are not zero and tells whether one of the flagged ones is above one.
fn write_levels(sink: &mut impl BinSink, levels: &[i16], start: GroupState, is_luma: bool, hides_sign: bool) -> bool {
    let mut state = start;
    let mut above_2 = None;
    for level in levels.iter().take(FLAGGED_ABOVE_1) {
        let magnitude = u32::from(level.unsigned_abs());
        if let Some(context) = state.above_1(is_luma) {
            sink.bin(context, magnitude > 1);
        }
        if magnitude > 1 && above_2.is_none() {
            above_2 = state.above_2(is_luma).map(|context| (context, magnitude > 2));
        }
        state.push(magnitude);
    }
    if let Some((context, bin)) = above_2 {
        sink.bin(context, bin);
    }
    let signed = &levels[..levels.len() - usize::from(hides_sign)];
    let signs = signed.iter().fold(0, |signs, &level| signs << 1 | u32::from(level < 0));
    sink.bypass_bits(signs, signed.len() as u32);
    let mut state = start;
    for level in levels {
        let magnitude = u32::from(level.unsigned_abs());
        if let Some(remaining) = magnitude.checked_sub(state.base()) {
            write_remaining(sink, remaining, state.rice());
        }
        state.push(magnitude);
    }
    state.has_above_1()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinates_of_the_last_level() {
        assert_eq!(split_coordinate(3), (3, 0, 0));
        assert_eq!(split_coordinate(4), (4, 0, 1));
        assert_eq!(split_coordinate(7), (5, 1, 1));
        assert_eq!(split_coordinate(13), (7, 1, 2));
        assert_eq!(split_coordinate(31), (9, 7, 3));
    }

    #[test]
    fn lengths_of_remaining_magnitudes() {
        assert_eq!(
            [0, 1, 3, 4, 5, 6, 8].map(|value| remaining_bits(value, 0)),
            [1, 2, 4, 6, 6, 8, 8]
        );
        assert_eq!([0, 7, 8, 11, 12].map(|value| remaining_bits(value, 1)), [2, 5, 7, 7, 9]);
    }
}
