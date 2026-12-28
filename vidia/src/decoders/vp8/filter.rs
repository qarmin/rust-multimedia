//! Loop filter, RFC 6386 section 15.

use wide::{i8x16, i16x8, u8x16};

use super::picture::{Picture, Plane};
use crate::decoders::common::interrupt;

/// Samples along an edge that are filtered at once.
const LANES: usize = 16;
const HALF: usize = LANES / 2;
/// Samples on one side of an edge that take part, and those on both.
const REACH: usize = 4;
const ACROSS: usize = 2 * REACH;
/// Those that a filter may change.
const CHANGED: std::ops::Range<usize> = 1..ACROSS - 1;
/// Distance of the edges inside a macroblock.
const BLOCK: usize = 4;

/// What the filter of one macroblock depends on.
#[derive(Clone, Copy, Default)]
pub struct Strength {
    pub level: u8,
    /// Whether the edges between its blocks are filtered too.
    pub inner: bool,
}

#[derive(Clone, Copy)]
struct Limits {
    edge: u8,
    interior: u8,
    high_variance: u8,
}

impl Limits {
    /// For the edges of macroblocks and for those inside.
    fn new(level: u8, sharpness: u8, is_key: bool) -> [Self; 2] {
        const SHARP_BASE: u8 = 9;
        let mut interior = level >> (u8::from(sharpness > 0) + u8::from(sharpness > 4));
        if sharpness > 0 {
            interior = interior.min(SHARP_BASE - sharpness);
        }
        let interior = interior.max(1);
        let high_variance = match (level, is_key) {
            (40.., true) => 2,
            (15.., true) | (15..20, false) => 1,
            (40.., false) => 3,
            (20.., false) => 2,
            _ => 0,
        };
        [level + 2, level].map(|level| Self {
            edge: level * 2 + interior,
            interior,
            high_variance,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Edge {
    Macroblock,
    Inner,
}

/// Macroblocks between two questions whether to stop.
const PLACES: usize = 256;

/// Filters a whole picture; `strengths` has one entry for each macroblock in raster order.
pub fn filter_picture(
    picture: &mut Picture,
    strengths: &[Strength],
    columns: usize,
    simple: bool,
    sharpness: u8,
    is_key: bool,
) {
    let [luma, u, v] = &mut picture.planes;
    for (index, strength) in strengths.iter().enumerate().filter(|(_, strength)| strength.level > 0) {
        let (column, row) = (index % columns, index / columns);
        if index.is_multiple_of(PLACES) && interrupt::requested() {
            return;
        }
        let limits = Limits::new(strength.level, sharpness, is_key);
        if simple {
            filter_macroblock::<true, _>(&mut Luma(luma), column, row, strength.inner, limits);
        } else {
            filter_macroblock::<false, _>(&mut Luma(luma), column, row, strength.inner, limits);
            filter_macroblock::<false, _>(&mut Chroma([u, v]), column, row, strength.inner, limits);
        }
    }
}

/// Samples across an edge, which lies in the middle.
type Across = [u8x16; ACROSS];

/// Gives access to all samples along an edge, by the position of the first sample behind it.
trait Block {
    const SIZE: usize;

    fn stride(&self) -> usize;
    fn load_columns(&self, position: usize) -> Across;
    fn store_columns(&mut self, position: usize, samples: &Across);
    fn load_rows(&self, position: usize) -> Across;
    fn store_rows(&mut self, position: usize, samples: &Across);
}

struct Luma<'a>(&'a mut Plane);

/// Both planes at once, each with half of the lanes.
struct Chroma<'a>([&'a mut Plane; 2]);

/// Rows of `WIDTH` samples, which start `REACH` samples in front of an edge.
#[inline]
fn row<const WIDTH: usize>(plane: &Plane, start: usize, index: usize) -> &[u8; WIDTH] {
    const { assert!(WIDTH <= LANES, "no other vectors") };
    let rest = &plane.samples[start + index * plane.width..];
    rest.first_chunk().expect("blocks are inside of planes")
}

#[inline]
fn row_mut<const WIDTH: usize>(plane: &mut Plane, start: usize, index: usize) -> &mut [u8; WIDTH] {
    let rest = &mut plane.samples[start + index * plane.width..];
    rest.first_chunk_mut().expect("blocks are inside of planes")
}

#[inline]
fn joined(first: [u8; HALF], second: [u8; HALF]) -> u8x16 {
    let mut lanes = [0; LANES];
    lanes[..HALF].copy_from_slice(&first);
    lanes[HALF..].copy_from_slice(&second);
    u8x16::from(lanes)
}

#[inline]
fn halves(samples: u8x16) -> [[u8; HALF]; 2] {
    let lanes = samples.to_array();
    let (halves, _) = lanes.as_chunks::<HALF>();
    [halves[0], halves[1]]
}

/// With the 128 samples numbered by vector and lane, this moves the highest bit of the number to its end.
#[inline]
fn interleaved(from: Across) -> Across {
    let mut to = [ZERO; ACROSS];
    for index in 0..ACROSS / 2 {
        let (first, second) = (from[index], from[index + ACROSS / 2]);
        to[2 * index] = first.interleave_low(second);
        to[2 * index + 1] = first.interleave_high(second);
    }
    to
}

/// Turns pairs of rows, where the second one is eight below the first, into columns.
#[inline]
fn columns_of(mut rows: Across) -> Across {
    for pair in &mut rows {
        let [_, second] = halves(*pair);
        *pair = pair.interleave_low(joined(second, second));
    }
    interleaved(interleaved(interleaved(rows)))
}

/// Turns columns into pairs of rows that follow each other.
#[inline]
fn rows_of(columns: &Across) -> Across {
    interleaved(interleaved(interleaved(*columns)))
}

impl Block for Luma<'_> {
    const SIZE: usize = LANES;

    #[inline]
    fn stride(&self) -> usize {
        self.0.width
    }

    #[inline]
    fn load_columns(&self, position: usize) -> Across {
        let start = position - REACH;
        columns_of(std::array::from_fn(|index| {
            joined(*row(self.0, start, index), *row(self.0, start, index + HALF))
        }))
    }

    #[inline]
    fn store_columns(&mut self, position: usize, samples: &Across) {
        for (index, pair) in rows_of(samples).into_iter().enumerate() {
            let [first, second] = halves(pair);
            *row_mut(self.0, position - REACH, 2 * index) = first;
            *row_mut(self.0, position - REACH, 2 * index + 1) = second;
        }
    }

    #[inline]
    fn load_rows(&self, position: usize) -> Across {
        let start = position - REACH * self.0.width;
        std::array::from_fn(|index| u8x16::from(*row(self.0, start, index)))
    }

    #[inline]
    fn store_rows(&mut self, position: usize, samples: &Across) {
        let start = position - REACH * self.0.width;
        for index in CHANGED {
            *row_mut(self.0, start, index) = samples[index].to_array();
        }
    }
}

impl Block for Chroma<'_> {
    const SIZE: usize = HALF;

    #[inline]
    fn stride(&self) -> usize {
        self.0[0].width
    }

    #[inline]
    fn load_columns(&self, position: usize) -> Across {
        let (start, [u, v]) = (position - REACH, &self.0);
        columns_of(std::array::from_fn(|index| {
            joined(*row(u, start, index), *row(v, start, index))
        }))
    }

    #[inline]
    fn store_columns(&mut self, position: usize, samples: &Across) {
        for (index, pair) in rows_of(samples).into_iter().enumerate() {
            let plane = &mut *self.0[index / REACH];
            let [first, second] = halves(pair);
            *row_mut(plane, position - REACH, 2 * index % HALF) = first;
            *row_mut(plane, position - REACH, 2 * index % HALF + 1) = second;
        }
    }

    #[inline]
    fn load_rows(&self, position: usize) -> Across {
        let (start, [u, v]) = (position - REACH * self.stride(), &self.0);
        std::array::from_fn(|index| joined(*row(u, start, index), *row(v, start, index)))
    }

    #[inline]
    fn store_rows(&mut self, position: usize, samples: &Across) {
        let start = position - REACH * self.stride();
        for index in CHANGED {
            let samples = halves(samples[index]);
            for (plane, samples) in self.0.iter_mut().zip(samples) {
                *row_mut(plane, start, index) = samples;
            }
        }
    }
}

fn filter_macroblock<const IS_SIMPLE: bool, B: Block>(
    block: &mut B,
    column: usize,
    row: usize,
    inner: bool,
    [outer_limits, inner_limits]: [Limits; 2],
) {
    let stride = block.stride();
    let origin = (row * stride + column) * B::SIZE;
    let first = |has_neighbour| if has_neighbour { 0 } else { BLOCK };
    let end = if inner { B::SIZE } else { BLOCK };
    let of_edge = |edge| {
        if edge == 0 {
            (Edge::Macroblock, outer_limits)
        } else {
            (Edge::Inner, inner_limits)
        }
    };
    for edge in (first(column > 0)..end).step_by(BLOCK) {
        let (kind, limits) = of_edge(edge);
        let mut samples = block.load_columns(origin + edge);
        if filter::<IS_SIMPLE>(&mut samples, kind, limits) {
            block.store_columns(origin + edge, &samples);
        }
    }
    for edge in (first(row > 0)..end).step_by(BLOCK) {
        let (kind, limits) = of_edge(edge);
        let position = origin + edge * stride;
        let mut samples = block.load_rows(position);
        if filter::<IS_SIMPLE>(&mut samples, kind, limits) {
            block.store_rows(position, &samples);
        }
    }
}

const ZERO: u8x16 = u8x16::splat(0);
/// What turns samples into signed numbers around zero and back.
const SIGN: u8x16 = u8x16::splat(0x80);

#[inline]
fn signed(samples: u8x16) -> i8x16 {
    (samples ^ SIGN).cast_signed()
}

#[inline]
fn unsigned(values: i8x16) -> u8x16 {
    values.cast_unsigned() ^ SIGN
}

#[inline]
fn distance(a: u8x16, b: u8x16) -> u8x16 {
    a.saturating_sub(b) | b.saturating_sub(a)
}

/// All bits set in the lanes that are not above the limit.
#[inline]
fn is_within(values: u8x16, limit: u8) -> u8x16 {
    values.saturating_sub(u8x16::splat(limit)).simd_eq(ZERO)
}

/// Shifts to the right; there is no such instruction for signed bytes.
#[inline]
fn shifted<const BITS: u32>(values: i8x16) -> i8x16 {
    (unsigned(values) >> BITS).cast_signed() - i8x16::splat((0x80_u8 >> BITS).cast_signed())
}

/// Filters across an edge. Returns whether anything may have changed.
#[inline]
fn filter<const IS_SIMPLE: bool>(samples: &mut Across, edge: Edge, limits: Limits) -> bool {
    let [p3, p2, p1, p0, q0, q1, q2, q3] = *samples;
    let step = distance(p0, q0);
    let step = step.saturating_add(step).saturating_add(distance(p1, q1) >> 1_u32);
    let mut is_filtered = is_within(step, limits.edge);
    let near_edge = distance(p1, p0).max(distance(q1, q0));
    if !IS_SIMPLE {
        let largest = near_edge
            .max(distance(p3, p2))
            .max(distance(p2, p1))
            .max(distance(q2, q1))
            .max(distance(q3, q2));
        is_filtered &= is_within(largest, limits.interior);
    }
    if is_filtered == ZERO {
        return false;
    }
    let is_filtered = is_filtered.cast_signed();
    let is_varied = if IS_SIMPLE {
        !i8x16::splat(0)
    } else {
        !is_within(near_edge, limits.high_variance).cast_signed()
    };
    let [p2, p1, p0, q0, q1, q2] = [p2, p1, p0, q0, q1, q2].map(signed);
    let mut outer = p1.saturating_sub(q1);
    if edge == Edge::Inner {
        outer &= is_varied;
    }
    let step = q0.saturating_sub(p0);
    // the same as with a single cut at the end, as all additions go in one direction
    let value = outer.saturating_add(step).saturating_add(step).saturating_add(step) & is_filtered;

    // moves the samples next to the edge towards each other
    let is_sharp = if edge == Edge::Inner { is_filtered } else { is_varied };
    let sharp = value & is_sharp;
    let after = shifted::<3>(sharp.saturating_add(i8x16::splat(4)));
    let before = shifted::<3>(sharp.saturating_add(i8x16::splat(3)));
    let (p0, q0) = (p0.saturating_add(before), q0.saturating_sub(after));
    let changed = if edge == Edge::Inner {
        let change = shifted::<1>(after + i8x16::splat(1)) & !is_varied;
        [p2, p1.saturating_add(change), p0, q0, q1.saturating_sub(change), q2]
    } else {
        let smooth = value & !is_varied;
        let [near, middle, far] = weighted(smooth);
        [
            p2.saturating_add(far),
            p1.saturating_add(middle),
            p0.saturating_add(near),
            q0.saturating_sub(near),
            q1.saturating_sub(middle),
            q2.saturating_sub(far),
        ]
    };
    for (index, values) in CHANGED.zip(changed) {
        samples[index] = unsigned(values);
    }
    true
}

/// Changes of the samples of a smooth edge, by their distance from it.
#[inline]
fn weighted(values: i8x16) -> [i8x16; 3] {
    const WEIGHTS: [i16; 3] = [27, 18, 9];
    let moved = unsigned(values);
    let middle = i16x8::splat(0x80);
    let (low, high) = (
        i16x8::from_u8x16_low(moved) - middle,
        i16x8::from_u8x16_high(moved) - middle,
    );
    WEIGHTS.map(|weight| {
        let change = |values: i16x8| ((values * i16x8::splat(weight) + i16x8::splat(63)) >> 7) + middle;
        signed(u8x16::narrow_i16x8(change(low), change(high)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The filter of RFC 6386, one sample at a time.
    fn expected(samples: [u8; ACROSS], edge: Edge, limits: Limits, simple: bool) -> [u8; ACROSS] {
        let clamp = |value: i32| value.clamp(-128, 127);
        let away = |a: usize, b: usize| i32::from(samples[a].abs_diff(samples[b]));
        let mut is_filtered = away(3, 4) * 2 + away(2, 5) / 2 <= i32::from(limits.edge);
        if !simple {
            is_filtered &= [0, 1, 2, 4, 5, 6]
                .iter()
                .all(|&index| away(index, index + 1) <= i32::from(limits.interior));
        }
        if !is_filtered {
            return samples;
        }
        let is_varied = simple || away(2, 3).max(away(4, 5)) > i32::from(limits.high_variance);
        let mut s = samples.map(|sample| i32::from(sample) - 128);
        let outer = if is_varied || edge == Edge::Macroblock {
            clamp(s[2] - s[5])
        } else {
            0
        };
        let value = clamp(outer + 3 * (s[4] - s[3]));
        if edge == Edge::Macroblock && !is_varied {
            for (weight, distance) in [(27, 0), (18, 1), (9, 2)] {
                let change = clamp((weight * value + 63) >> 7);
                s[3 - distance] += change;
                s[4 + distance] -= change;
            }
        } else {
            let after = clamp(value + 4) >> 3;
            s[3] += clamp(value + 3) >> 3;
            s[4] -= after;
            if !is_varied {
                s[2] += (after + 1) >> 1;
                s[5] -= (after + 1) >> 1;
            }
        }
        s.map(|value| (clamp(value) + 128) as u8)
    }

    #[test]
    fn vectors_give_the_same_as_single_samples() {
        let mut state = 1_u32;
        let mut random = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            state >> 16
        };
        for round in 0..20_000 {
            let spread = [2, 6, 20, 256][round % 4];
            let base = random() % 256;
            let samples: [[u8; LANES]; ACROSS] =
                std::array::from_fn(|_| std::array::from_fn(|_| (base + random() % spread).min(255) as u8));
            let limits = Limits::new((random() % 64) as u8, (random() % 8) as u8, random() % 2 == 0)[round / 4 % 2];
            for (edge, simple) in [
                (Edge::Macroblock, false),
                (Edge::Inner, false),
                (Edge::Macroblock, true),
                (Edge::Inner, true),
            ] {
                let mut result = samples.map(u8x16::from);
                if simple {
                    filter::<true>(&mut result, edge, limits);
                } else {
                    filter::<false>(&mut result, edge, limits);
                }
                let result = result.map(u8x16::to_array);
                for lane in 0..LANES {
                    let expected = expected(samples.map(|row| row[lane]), edge, limits, simple);
                    assert_eq!(
                        result.map(|row| row[lane]),
                        expected,
                        "{:?}",
                        samples.map(|row| row[lane])
                    );
                }
            }
        }
    }
}
