//! The loop filter, VP9 bitstream specification, section 8.8.

#![expect(
    clippy::inline_always,
    reason = "the steps only become vector instructions when they end up in one loop"
)]

use wide::i16x8;

use super::{
    block::TransformSize,
    picture::{Area, LANES, Sample},
};

pub(super) const MAX_LEVEL: i32 = 63;
/// Samples on one side of an edge that take part.
pub(super) const REACH: usize = 8;
/// The same for all but the widest filter.
pub(super) const NEAR: usize = REACH / 2;

/// Sixteen bits are enough for samples of up to 12 bits.
type Lanes = i16x8;
/// All bits set in the lanes where a condition holds.
type Mask = i16x8;
/// Samples across an edge, which lies in the middle.
pub(super) type Across = [Lanes; 2 * REACH];

const ZERO: Lanes = i16x8::ZERO;

#[derive(Clone, Copy, Debug)]
pub(super) struct Strength {
    pub(super) limit: i16,
    /// For the difference right at the edge.
    pub(super) edge_limit: i16,
    /// Above it only the samples right at the edge change.
    pub(super) variance: i16,
}

/// Pieces that are filtered at once.
pub(super) const PIECES: usize = 4;

/// `LANES` samples along an edge.
#[derive(Clone, Copy, Debug)]
pub(super) struct Piece {
    /// Of the first sample behind the edge.
    pub(super) position: usize,
    pub(super) size: TransformSize,
    pub(super) strength: Strength,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Between {
    Columns,
    Rows,
}

/// Filters pieces of edges that do not touch each other, one after the other.
#[inline(always)]
pub(super) fn filter_pieces<S: Sample>(plane: &mut Area<'_, S>, pieces: &[Piece], between: Between, bit_depth: u8) {
    for &Piece {
        position,
        size,
        strength,
    } in pieces
    {
        match between {
            Between::Columns => filter_between_columns(plane, position, size, strength, bit_depth),
            Between::Rows => filter_between_rows(plane, position, size, strength, bit_depth),
        }
    }
}

impl Strength {
    pub(super) fn new(level: i16, sharpness: u8, bit_depth: u8) -> Self {
        let sharpness = i16::from(sharpness);
        let shift = match sharpness {
            0 => 0,
            1..=4 => 1,
            _ => 2,
        };
        let max = if sharpness > 0 { 9 - sharpness } else { MAX_LEVEL as i16 };
        let limit = (level >> shift).min(max).max(1);
        let scale = bit_depth - 8;
        Self {
            limit: limit << scale,
            edge_limit: (2 * (level + 2) + limit) << scale,
            variance: (level >> 4) << scale,
        }
    }
}

#[inline(always)]
fn distance(a: Lanes, b: Lanes) -> Lanes {
    (a - b).abs()
}

#[inline(always)]
fn is_above(a: Lanes, limit: i16) -> Mask {
    a.simd_gt(Lanes::splat(limit))
}

/// Whether the samples `FROM` to `TO` away from the edge are all like those at the edge.
#[inline(always)]
fn is_even<const FROM: usize, const TO: usize>(s: &Across, limit: i16) -> Mask {
    let mut largest = ZERO;
    for away in FROM..=TO {
        largest = largest
            .max(distance(s[REACH - 1 - away], s[REACH - 1]))
            .max(distance(s[REACH + away], s[REACH]));
    }
    !is_above(largest, limit)
}

/// Means of the samples around each one but those at the ends, `SIDE` on each side. The others are left as zeros.
#[inline(always)]
pub(super) fn means<const SIDE: usize>(s: &Across) -> Across {
    let (first, last) = (REACH - 1 - SIDE, REACH + SIDE);
    let bits = (2 * SIDE + 2).ilog2();
    let mut means = [ZERO; 2 * REACH];
    // the window around the first changed sample, which reaches over the end
    let mut sum = Lanes::splat(1 << (bits - 1));
    for index in 0..=2 * SIDE {
        sum += s[first + (index + 1).saturating_sub(SIDE)];
    }
    for index in first + 1..last {
        // 16 samples of 12 bits just fit without the sign
        means[index] = ((sum + s[index]).cast_unsigned() >> bits).cast_signed();
        let (gone, new) = (index.saturating_sub(SIDE).max(first), (index + SIDE + 1).min(last));
        sum += s[new] - s[gone];
    }
    means
}

/// Replaces the samples of the selected lanes by the means of those around them.
#[inline(always)]
fn smooth<const SIDE: usize>(s: &Across, to: &mut Across, is_selected: Mask) {
    let means = means::<SIDE>(s);
    for index in REACH - SIDE..REACH + SIDE {
        to[index] = is_selected.bitselect(means[index], to[index]);
    }
}

/// Changes up to two samples on each side of the selected lanes.
#[inline(always)]
fn sharpen(s: &mut Across, is_selected: Mask, is_varied: Mask, bit_depth: u8) {
    let middle = 0x80 << (bit_depth - 8);
    let (lowest, highest, middle) = (Lanes::splat(-middle), Lanes::splat(middle - 1), Lanes::splat(middle));
    let clamp = |value: Lanes| value.min(highest).max(lowest);
    let add = |value: i16| Lanes::splat(value);
    let [p1, p0, q0, q1] = [REACH - 2, REACH - 1, REACH, REACH + 1].map(|index| s[index] - middle);
    let step = q0 - p0;
    let base = clamp((clamp(p1 - q1) & is_varied) + step + step + step);
    let (first, second) = (clamp(base + add(4)) >> 3, clamp(base + add(3)) >> 3);
    let outer = ((first + add(1)) >> 1) & !is_varied;
    let results = [p1 + outer, p0 + second, q0 - first, q1 - outer];
    for (to, result) in s[REACH - 2..].iter_mut().zip(results) {
        *to = is_selected.bitselect(clamp(result) + middle, *to);
    }
}

/// Filters across an edge and returns how many samples on each side may have changed.
#[inline(always)]
fn filter_edge(s: &mut Across, size: TransformSize, strength: Strength, bit_depth: u8) -> usize {
    let [p3, p2, p1, p0, q0, q1, q2, q3] = [4, 5, 6, 7, 8, 9, 10, 11].map(|index| s[index]);
    let next_to_edge = distance(p1, p0).max(distance(q1, q0));
    let largest = next_to_edge
        .max(distance(p3, p2))
        .max(distance(p2, p1))
        .max(distance(q2, q1))
        .max(distance(q3, q2));
    let step = distance(p0, q0);
    let step = step + step + (distance(p1, q1) >> 1);
    let is_filtered = !(is_above(largest, strength.limit) | is_above(step, strength.edge_limit));
    if is_filtered.none() {
        return 0;
    }
    let is_varied = is_above(next_to_edge, strength.variance);
    let unit = 1 << (bit_depth - 8);
    let is_flat = if size >= TransformSize::T8x8 {
        is_filtered & is_even::<1, 3>(s, unit)
    } else {
        ZERO
    };
    if is_flat.none() {
        sharpen(s, is_filtered, is_varied, bit_depth);
        return 2;
    }
    let is_wide = if size >= TransformSize::T16x16 {
        is_flat & is_even::<4, 7>(s, unit)
    } else {
        ZERO
    };
    let before = *s;
    sharpen(s, is_filtered & !is_flat, is_varied, bit_depth);
    smooth::<3>(&before, s, is_flat);
    if is_wide.none() {
        return 3;
    }
    smooth::<7>(&before, s, is_wide);
    7
}

/// `COUNT` neighbouring rows from `start` on.
#[inline(always)]
fn load<S: Sample, const COUNT: usize>(samples: &[S], start: usize, stride: usize) -> [Lanes; COUNT] {
    let samples = &samples[start..][..(COUNT - 1) * stride + LANES];
    let mut rows = [ZERO; COUNT];
    for (row, to) in rows.iter_mut().enumerate() {
        if let Some(from) = samples[row * stride..].first_chunk() {
            *to = S::widened(from);
        }
    }
    rows
}

#[inline(always)]
fn save<S: Sample>(rows: &[Lanes], samples: &mut [S], start: usize, stride: usize) {
    let samples = &mut samples[start..][..(rows.len() - 1) * stride + LANES];
    for (row, &lanes) in rows.iter().enumerate() {
        if let Some(to) = samples[row * stride..].first_chunk_mut() {
            *to = S::narrowed(lanes);
        }
    }
}

#[inline(always)]
fn transposed(s: &Across, from: usize) -> [Lanes; LANES] {
    i16x8::transpose(std::array::from_fn(|index| s[from + index]))
}

/// The samples nearest to the edge at their places, without those further away.
#[inline(always)]
fn near_edge(near: [Lanes; 2 * NEAR]) -> Across {
    let mut s = [ZERO; 2 * REACH];
    s[NEAR..REACH + NEAR].copy_from_slice(&near);
    s
}

/// Filters the samples along an edge in front of the sample at `position`. Those that lie out of the picture change
/// too, which nobody sees. All but `T16x16` need only the nearest samples.
#[inline(always)]
fn filter_between_columns<S: Sample>(
    plane: &mut Area<'_, S>,
    position: usize,
    size: TransformSize,
    strength: Strength,
    bit_depth: u8,
) {
    let (samples, stride) = (&mut *plane.samples, plane.stride);
    let mut s = if size >= TransformSize::T16x16 {
        let left = i16x8::transpose(load(samples, position - REACH, stride));
        let right = i16x8::transpose(load(samples, position, stride));
        std::array::from_fn(|index| {
            if index < REACH {
                left[index]
            } else {
                right[index - REACH]
            }
        })
    } else {
        near_edge(i16x8::transpose(load(samples, position - NEAR, stride)))
    };
    match filter_edge(&mut s, size, strength, bit_depth) {
        0 => {}
        1..=NEAR => save(&transposed(&s, NEAR), samples, position - NEAR, stride),
        _ => {
            save(&transposed(&s, 0), samples, position - REACH, stride);
            save(&transposed(&s, REACH), samples, position, stride);
        }
    }
}

/// The same for an edge that lies above the sample at `position`.
#[inline(always)]
fn filter_between_rows<S: Sample>(
    plane: &mut Area<'_, S>,
    position: usize,
    size: TransformSize,
    strength: Strength,
    bit_depth: u8,
) {
    let (samples, stride) = (&mut *plane.samples, plane.stride);
    let mut s = if size >= TransformSize::T16x16 {
        load(samples, position - REACH * stride, stride)
    } else {
        near_edge(load(samples, position - NEAR * stride, stride))
    };
    match filter_edge(&mut s, size, strength, bit_depth) {
        0 => {}
        2 => save(&s[REACH - 2..REACH + 2], samples, position - 2 * stride, stride),
        3 => save(&s[REACH - 3..REACH + 3], samples, position - 3 * stride, stride),
        _ => save(&s[REACH - 7..REACH + 7], samples, position - 7 * stride, stride),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::vp9::filter_bytes;

    const SIDE: usize = 64;

    type Filter<S> = fn(&mut Area<'_, S>, &[Piece], Between);

    /// Compares a filter for several pieces at once with the one for single pieces.
    fn compare<S: Sample + PartialEq>(bit_depth: u8, new: fn(i32) -> S, filter: Filter<S>) {
        let mut state = 1_u32;
        let mut random = |end: u32| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (state >> 16) % end
        };
        let max = (1_u32 << bit_depth) - 1;
        for round in 0..20_000 {
            let (base, spread) = (random(max + 1), [2, 3, 12, 256][round % 4] << (bit_depth - 8));
            let samples: Vec<S> = (0..SIDE * SIDE)
                .map(|_| new((base + random(spread)).min(max) as i32))
                .collect();
            let is_one_line = round % 8 < 4;
            let pieces: [Piece; PIECES] = std::array::from_fn(|index| {
                let along = 16 + LANES * index;
                Piece {
                    position: if is_one_line { 16 } else { along } * SIDE + along,
                    size: [TransformSize::T4x4, TransformSize::T8x8, TransformSize::T16x16][random(3) as usize],
                    strength: Strength::new(random(64) as i16, random(8) as u8, bit_depth),
                }
            });
            let between = if is_one_line || round % 16 < 12 {
                Between::Rows
            } else {
                Between::Columns
            };
            for count in 1..=PIECES {
                let run = |filter: &dyn Fn(&mut Area<'_, S>, &[Piece])| {
                    let mut samples = samples.clone();
                    let mut plane = Area {
                        samples: &mut samples,
                        stride: SIDE,
                        first_row: 0,
                    };
                    filter(&mut plane, &pieces[..count]);
                    samples
                };
                let expected = run(&|plane, pieces| filter_pieces(plane, pieces, between, bit_depth));
                let result = run(&|plane, pieces| filter(plane, pieces, between));
                let first = result.iter().zip(&expected).position(|(a, b)| a != b);
                assert_eq!(
                    first.map(|at| (at % SIDE, at / SIDE)),
                    None,
                    "{between:?} {count} {round} {pieces:?}"
                );
            }
        }
    }

    #[test]
    fn pairs_give_the_same_as_single_pieces() {
        compare(8, |value| value as u8, filter_bytes::filter_pieces);
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn avx2_gives_the_same_for_more_bits() {
        fn filter<const BIT_DEPTH: u8>(plane: &mut Area<'_, u16>, pieces: &[Piece], between: Between) {
            for pieces in pieces.chunks(crate::decoders::vp9::filter_words_avx2::PIECES) {
                // SAFETY: the test asks the processor for this feature.
                unsafe { crate::decoders::vp9::filter_words_avx2::filter_pieces(plane, pieces, between, BIT_DEPTH) }
            }
        }
        if crate::decoders::common::simd::has_avx2() {
            compare(10, |value| value as u16, filter::<10>);
            compare(12, |value| value as u16, filter::<12>);
        }
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn avx2_gives_the_same_as_single_pieces() {
        if crate::decoders::common::simd::has_avx2() {
            compare(
                8,
                |value| value as u8,
                |plane, pieces, between| {
                    // SAFETY: the processor was just asked for this feature.
                    unsafe { crate::decoders::vp9::filter_avx2::filter_pieces(plane, pieces, between) }
                },
            );
        }
    }
}
