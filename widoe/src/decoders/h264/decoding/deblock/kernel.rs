//! The deblocking filter for the samples across an edge, clauses 8.7.2.2 to 8.7.2.4.

use crate::decoders::{
    common::with_avx2,
    h264::{
        picture::{Coefficient, Sample},
        tables::filter::{ALPHA, BETA, CLIPS},
    },
};

/// Samples along an edge that are filtered together.
pub(super) const LANES: usize = 16;

/// From `p3` to `p0` and from `q0` to `q3`.
pub(super) type Rows<S> = [[S; LANES]; 8];

/// The same with a line across the edge for every lane.
pub(super) type Lanes<S> = [[S; 8]; LANES];

/// The strength where macroblocks predicted inside of the picture meet.
pub(super) const STRONGEST: u8 = 4;

/// Thresholds of every sample. An `alpha` of zero leaves the samples as they are.
#[derive(Clone, Copy)]
pub(super) struct Thresholds<C> {
    alpha: [C; LANES],
    beta: [C; LANES],
    clip: [C; LANES],
}

/// What the thresholds of a slice are moved by, and the bit depth.
#[derive(Debug, Clone, Copy)]
pub(super) struct Offsets {
    pub(super) alpha: i32,
    pub(super) beta: i32,
    pub(super) bit_depth: u32,
}

impl<C: Coefficient> Thresholds<C> {
    /// Clause 8.7.2.2 for equal pieces of an edge with a strength and an average quantiser each. `None` when nothing is
    /// filtered.
    #[inline(always)]
    pub(super) fn new<const PIECES: usize>(
        strengths: &[u8; PIECES],
        quantisers: &[i32; PIECES],
        offsets: Offsets,
    ) -> Option<Self> {
        const LAST: i32 = 51;
        let length = LANES / PIECES;
        let mut thresholds = Self {
            alpha: [C::default(); LANES],
            beta: [C::default(); LANES],
            clip: [C::default(); LANES],
        };
        let mut is_filtered = false;
        for (piece, (&strength, quantiser)) in strengths.iter().zip(quantisers).enumerate() {
            if strength == 0 {
                continue;
            }
            let index = (quantiser + offsets.alpha).clamp(0, LAST) as usize;
            let alpha = i32::from(ALPHA[index]);
            let beta = i32::from(BETA[(quantiser + offsets.beta).clamp(0, LAST) as usize]);
            if alpha == 0 || beta == 0 {
                continue;
            }
            is_filtered = true;
            let clip = i32::from(CLIPS[usize::from(strength - 1) % CLIPS.len()][index]);
            let scaled = |value: i32| C::new(value << (offsets.bit_depth - 8));
            let lanes = piece * length..(piece + 1) * length;
            thresholds.alpha[lanes.clone()].fill(scaled(alpha));
            thresholds.beta[lanes.clone()].fill(scaled(beta));
            thresholds.clip[lanes].fill(scaled(clip));
        }
        is_filtered.then_some(thresholds)
    }
}

#[inline(always)]
fn distance<C: Coefficient>(a: C, b: C) -> C {
    a.max(b) - a.min(b)
}

#[inline(always)]
fn load<S: Sample>(rows: &Rows<S>) -> [[S::Coefficient; LANES]; 8] {
    let mut wide = [[S::Coefficient::default(); LANES]; 8];
    for row in 0..8 {
        for lane in 0..LANES {
            wide[row][lane] = S::Coefficient::new(rows[row][lane].get());
        }
    }
    wide
}

#[inline(always)]
fn select<C: Coefficient>(condition: bool, first: C, second: C) -> C {
    if condition { first } else { second }
}

/// Clause 8.7.2.3. The filter of chroma only changes the samples next to the edge.
#[inline(always)]
fn normal<S: Sample, const IS_CHROMA: bool>(rows: &mut Rows<S>, thresholds: &Thresholds<S::Coefficient>, largest: i32) {
    let [_, p2, p1, p0, q0, q1, q2, _] = load(rows);
    let zero = S::Coefficient::default();
    let one = S::Coefficient::new(1);
    let four = S::Coefficient::new(4);
    let largest = S::Coefficient::new(largest);
    for lane in 0..LANES {
        let (p2, p1, p0) = (p2[lane], p1[lane], p0[lane]);
        let (q0, q1, q2) = (q0[lane], q1[lane], q2[lane]);
        let (alpha, beta, clip) = (thresholds.alpha[lane], thresholds.beta[lane], thresholds.clip[lane]);
        let is_filtered = (distance(p0, q0) < alpha) & (distance(p1, p0) < beta) & (distance(q1, q0) < beta);
        let (is_p_flat, is_q_flat) = (distance(p2, p0) < beta, distance(q2, q0) < beta);
        let most = if IS_CHROMA {
            clip + one
        } else {
            clip + select(is_p_flat, one, zero) + select(is_q_flat, one, zero)
        };
        let step = q0 - p0;
        let delta = step + step + step + step + (p1 - q1) + four;
        let delta = delta.shifted::<3>().max(-most).min(most);
        let delta = select(is_filtered, delta, zero);
        rows[3][lane] = S::new((p0 + delta).max(zero).min(largest).get());
        rows[4][lane] = S::new((q0 - delta).max(zero).min(largest).get());
        if !IS_CHROMA {
            let middle = (p0 + q0 + one).shifted::<1>();
            let of_p = (p2 + middle - p1 - p1).shifted::<1>().max(-clip).min(clip);
            let of_q = (q2 + middle - q1 - q1).shifted::<1>().max(-clip).min(clip);
            rows[2][lane] = S::new((p1 + select(is_filtered & is_p_flat, of_p, zero)).get());
            rows[5][lane] = S::new((q1 + select(is_filtered & is_q_flat, of_q, zero)).get());
        }
    }
}

/// Clause 8.7.2.4.
#[inline(always)]
fn strong<S: Sample, const IS_CHROMA: bool>(rows: &mut Rows<S>, thresholds: &Thresholds<S::Coefficient>) {
    let [p3, p2, p1, p0, q0, q1, q2, q3] = load(rows);
    let two = S::Coefficient::new(2);
    let four = S::Coefficient::new(4);
    for lane in 0..LANES {
        let (p3, p2, p1, p0) = (p3[lane], p2[lane], p1[lane], p0[lane]);
        let (q0, q1, q2, q3) = (q0[lane], q1[lane], q2[lane], q3[lane]);
        let (alpha, beta) = (thresholds.alpha[lane], thresholds.beta[lane]);
        let step = distance(p0, q0);
        let is_filtered = (step < alpha) & (distance(p1, p0) < beta) & (distance(q1, q0) < beta);
        let plain_p = (p1 + p1 + p0 + q1 + two).shifted::<2>();
        let plain_q = (q1 + q1 + q0 + p1 + two).shifted::<2>();
        if IS_CHROMA {
            rows[3][lane] = S::new(select(is_filtered, plain_p, p0).get());
            rows[4][lane] = S::new(select(is_filtered, plain_q, q0).get());
            continue;
        }
        let is_small = is_filtered & (step < alpha.shifted::<2>() + two);
        let is_p_flat = is_small & (distance(p2, p0) < beta);
        let is_q_flat = is_small & (distance(q2, q0) < beta);
        let sum = p0 + q0;
        let p = [
            (p2 + p1 + p1 + sum + sum + q1 + four).shifted::<3>(),
            (p2 + p1 + sum + two).shifted::<2>(),
            (p3 + p3 + p2 + p2 + p2 + p1 + sum + four).shifted::<3>(),
        ];
        let q = [
            (p1 + sum + sum + q1 + q1 + q2 + four).shifted::<3>(),
            (sum + q1 + q2 + two).shifted::<2>(),
            (q3 + q3 + q2 + q2 + q2 + q1 + sum + four).shifted::<3>(),
        ];
        rows[3][lane] = S::new(select(is_p_flat, p[0], select(is_filtered, plain_p, p0)).get());
        rows[2][lane] = S::new(select(is_p_flat, p[1], p1).get());
        rows[1][lane] = S::new(select(is_p_flat, p[2], p2).get());
        rows[4][lane] = S::new(select(is_q_flat, q[0], select(is_filtered, plain_q, q0)).get());
        rows[5][lane] = S::new(select(is_q_flat, q[1], q1).get());
        rows[6][lane] = S::new(select(is_q_flat, q[2], q2).get());
    }
}

#[inline(always)]
fn filter_portable<S: Sample>(
    rows: &mut Rows<S>,
    thresholds: &Thresholds<S::Coefficient>,
    is_strong: bool,
    is_chroma: bool,
    largest: i32,
) {
    match (is_strong, is_chroma) {
        (false, false) => normal::<S, false>(rows, thresholds, largest),
        (false, true) => normal::<S, true>(rows, thresholds, largest),
        (true, false) => strong::<S, false>(rows, thresholds),
        (true, true) => strong::<S, true>(rows, thresholds),
    }
}

/// Takes samples from both in turn.
#[inline(always)]
fn interleaved<S: Sample>(first: &[S; LANES], second: &[S; LANES]) -> [[S; LANES]; 2] {
    const HALF: usize = LANES / 2;
    let mut lower = [S::default(); LANES];
    let mut upper = [S::default(); LANES];
    for index in 0..HALF {
        lower[2 * index] = first[index];
        lower[2 * index + 1] = second[index];
        upper[2 * index] = first[HALF + index];
        upper[2 * index + 1] = second[HALF + index];
    }
    [lower, upper]
}

/// Rotates the seven bits of the place of a sample (three of the row, then four in it) by one.
#[inline(always)]
fn rotated<S: Sample>(rows: &Rows<S>) -> Rows<S> {
    let pairs: [[[S; LANES]; 2]; 4] = [
        interleaved(&rows[0], &rows[4]),
        interleaved(&rows[1], &rows[5]),
        interleaved(&rows[2], &rows[6]),
        interleaved(&rows[3], &rows[7]),
    ];
    let mut turned = [[S::default(); LANES]; 8];
    turned.copy_from_slice(pairs.as_flattened());
    turned
}

#[inline(always)]
fn filter_lanes_portable<S: Sample>(
    lanes: &mut Lanes<S>,
    thresholds: &Thresholds<S::Coefficient>,
    is_strong: bool,
    is_chroma: bool,
    largest: i32,
) {
    // in pairs of lanes the place in the lane is the lowest part of the seven bits, four rotations make it the highest
    let mut rows = [[S::default(); LANES]; 8];
    rows.as_flattened_mut().copy_from_slice(lanes.as_flattened());
    let mut rows = rotated(&rotated(&rotated(&rotated(&rows))));
    filter_portable::<S>(&mut rows, thresholds, is_strong, is_chroma, largest);
    let rows = rotated(&rotated(&rotated(&rows)));
    lanes.as_flattened_mut().copy_from_slice(rows.as_flattened());
}

/// Filters the samples along a vertical edge.
pub(super) fn filter_lanes<S: Sample>(
    lanes: &mut Lanes<S>,
    thresholds: &Thresholds<S::Coefficient>,
    is_strong: bool,
    is_chroma: bool,
    largest: i32,
) {
    with_avx2!(filter_lanes_portable::<S: Sample>(
        lanes: &mut Lanes<S>,
        thresholds: &Thresholds<S::Coefficient>,
        is_strong: bool,
        is_chroma: bool,
        largest: i32,
    ));
}

/// Filters the samples along an edge.
pub(super) fn filter<S: Sample>(
    rows: &mut Rows<S>,
    thresholds: &Thresholds<S::Coefficient>,
    is_strong: bool,
    is_chroma: bool,
    largest: i32,
) {
    with_avx2!(filter_portable::<S: Sample>(
        rows: &mut Rows<S>,
        thresholds: &Thresholds<S::Coefficient>,
        is_strong: bool,
        is_chroma: bool,
        largest: i32,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFFSETS: Offsets = Offsets {
        alpha: 0,
        beta: 0,
        bit_depth: 8,
    };

    fn step(left: u8, right: u8) -> Rows<u8> {
        std::array::from_fn(|row| [if row < 4 { left } else { right }; LANES])
    }

    #[test]
    fn small_steps_are_smoothed() {
        let mut rows = step(100, 110);
        let strong = Thresholds::new(&[4; 4], &[40; 4], OFFSETS).unwrap();
        filter::<u8>(&mut rows, &strong, true, false, 255);
        assert_eq!(rows.map(|row| row[0]), [100, 101, 103, 104, 106, 108, 109, 110]);
        let mut rows = step(100, 110);
        filter::<u8>(&mut rows, &strong, true, true, 255);
        assert_eq!(rows.map(|row| row[15]), [100, 100, 100, 103, 108, 110, 110, 110]);
        let mut rows = step(100, 110);
        let normal = Thresholds::new(&[1, 0, 2, 3], &[40; 4], OFFSETS).unwrap();
        filter::<u8>(&mut rows, &normal, false, false, 255);
        assert_eq!(rows.map(|row| row[0]), [100, 100, 102, 104, 106, 107, 110, 110]);
        assert_eq!(rows.map(|row| row[4]), [100, 100, 100, 100, 110, 110, 110, 110]);
    }

    #[test]
    fn lanes_are_rows_turned() {
        let mut rows: Rows<u8> = std::array::from_fn(|row| std::array::from_fn(|lane| (90 + 3 * row + lane) as u8));
        let mut lanes: Lanes<u8> = std::array::from_fn(|lane| std::array::from_fn(|row| rows[row][lane]));
        let thresholds = Thresholds::new(&[1, 2, 0, 3], &[45; 4], OFFSETS).unwrap();
        filter::<u8>(&mut rows, &thresholds, false, false, 255);
        filter_lanes::<u8>(&mut lanes, &thresholds, false, false, 255);
        assert_eq!(
            lanes,
            std::array::from_fn(|lane| std::array::from_fn(|row| rows[row][lane]))
        );
    }

    #[test]
    fn large_steps_stay() {
        let mut rows = step(20, 200);
        let thresholds = Thresholds::new(&[4; 4], &[40; 4], OFFSETS).unwrap();
        filter::<u8>(&mut rows, &thresholds, true, false, 255);
        assert_eq!(rows, step(20, 200));
        assert!(Thresholds::<i16>::new(&[4; 4], &[10; 4], OFFSETS).is_none());
    }

    #[test]
    fn both_versions_agree() {
        for seed in 0..200_u32 {
            let rows: Rows<u16> = std::array::from_fn(|row| {
                std::array::from_fn(|lane| {
                    let noise =
                        (seed.wrapping_mul(7919) + (row * 31 + lane * 17) as u32).wrapping_mul(2_654_435_761) >> 27;
                    500 + noise as u16
                })
            });
            let strengths = std::array::from_fn(|piece| (seed as usize + piece) as u8 % 4);
            let offsets = Offsets {
                bit_depth: 10,
                ..OFFSETS
            };
            let Some(thresholds) = Thresholds::new::<4>(&strengths, &[seed as i32 % 52; 4], offsets) else {
                continue;
            };
            for (is_strong, is_chroma) in [(false, false), (false, true), (true, false), (true, true)] {
                let (mut first, mut second) = (rows, rows);
                filter::<u16>(&mut first, &thresholds, is_strong, is_chroma, 1023);
                filter_portable::<u16>(&mut second, &thresholds, is_strong, is_chroma, 1023);
                assert_eq!(first, second);
            }
        }
    }
}
