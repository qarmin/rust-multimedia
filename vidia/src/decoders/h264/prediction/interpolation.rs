//! Samples between those of a reference picture, clause 8.4.2.2.

#[cfg(target_arch = "x86_64")]
mod avx2;

#[cfg(target_arch = "x86_64")]
use crate::decoders::common::simd::has_avx2;
use crate::decoders::{
    common::with_avx2,
    h264::picture::{Coefficient, Sample},
};

/// Samples that the filter reads in front of a block and, one more, behind it.
pub(crate) const BEFORE: usize = 2;
pub(crate) const AROUND: usize = 5;
/// Distance of the rows of the blocks that are filtered.
pub(crate) const STRIDE: usize = 32;
/// Rows and columns of the largest block with what lies around it.
const LARGEST: usize = 16 + AROUND;
/// Room for them.
pub(crate) const SOURCE: usize = LARGEST * STRIDE;

/// Which samples lie halfway between the whole ones: beside, below or in both directions.
#[derive(Clone, Copy)]
enum Half {
    /// `b` of figure 8-4, and `s` one row below.
    Beside { below: usize },
    /// `h`, and `m` one column to the right.
    Below { beside: usize },
    /// `j`
    Middle,
    /// Whole samples: `G`, `H` and `M`.
    Whole { beside: usize, below: usize },
}

#[inline(always)]
fn six_taps<C: Coefficient>(taps: [C; 6]) -> C {
    let inner = taps[2].plus(taps[3]).times(C::new(20));
    let outer = taps[1].plus(taps[4]).times(C::new(5));
    taps[0].plus(taps[5]).plus(inner).minus(outer)
}

#[inline(always)]
fn sample<S: Sample>(value: S) -> S::Coefficient {
    S::Coefficient::new(value.get())
}

/// `source` begins two samples above and to the left of the block.
#[inline(always)]
fn beside_row<S: Sample, const W: usize>(source: &[S; STRIDE], largest: i32) -> [S; W] {
    let mut row = [S::default(); W];
    for x in 0..W {
        let taps = [
            sample(source[x]),
            sample(source[x + 1]),
            sample(source[x + 2]),
            sample(source[x + 3]),
            sample(source[x + 4]),
            sample(source[x + 5]),
        ];
        let value = six_taps(taps).plus(S::Coefficient::new(16)).shifted::<5>();
        row[x] = S::new(value.get().clamp(0, largest));
    }
    row
}

#[inline(always)]
fn below_row<S: Sample, const W: usize>(rows: &[[S; STRIDE]], beside: usize, largest: i32) -> [S; W] {
    let Some(rows) = rows.first_chunk::<6>() else {
        return [S::default(); W];
    };
    let mut row = [S::default(); W];
    for x in 0..W {
        let at = x + BEFORE + beside;
        let taps = [
            sample(rows[0][at]),
            sample(rows[1][at]),
            sample(rows[2][at]),
            sample(rows[3][at]),
            sample(rows[4][at]),
            sample(rows[5][at]),
        ];
        let value = six_taps(taps).plus(S::Coefficient::new(16)).shifted::<5>();
        row[x] = S::new(value.get().clamp(0, largest));
    }
    row
}

/// Sums of the horizontal filter, which the vertical one goes on with.
type Sums<S, const W: usize> = [[<S as Sample>::Coefficient; W]; LARGEST];

#[inline(always)]
fn sums<S: Sample, const W: usize>(rows: &[[S; STRIDE]], height: usize) -> Sums<S, W> {
    let mut sums = [[S::Coefficient::default(); W]; LARGEST];
    for (sums, source) in sums.iter_mut().zip(rows).take(height + AROUND) {
        for x in 0..W {
            sums[x] = six_taps([
                sample(source[x]),
                sample(source[x + 1]),
                sample(source[x + 2]),
                sample(source[x + 3]),
                sample(source[x + 4]),
                sample(source[x + 5]),
            ]);
        }
    }
    sums
}

#[inline(always)]
fn middle_row<S: Sample, const W: usize>(sums: &Sums<S, W>, y: usize, largest: i32) -> [S; W] {
    let mut row = [S::default(); W];
    let Some(sums) = sums[y..].first_chunk::<6>() else {
        return row;
    };
    for x in 0..W {
        let outer = sums[0][x].get() + sums[5][x].get();
        let near = sums[1][x].get() + sums[4][x].get();
        let inner = sums[2][x].get() + sums[3][x].get();
        row[x] = S::new(((outer - 5 * near + 20 * inner + 512) >> 10).clamp(0, largest));
    }
    row
}

/// One row of a block of samples of this kind; `sums` are there for those in the middle.
#[inline(always)]
fn row_of<S: Sample, const W: usize>(
    rows: &[[S; STRIDE]],
    sums: Option<&Sums<S, W>>,
    kind: Half,
    y: usize,
    largest: i32,
) -> [S; W] {
    match kind {
        Half::Beside { below } => beside_row::<S, W>(&rows[y + BEFORE + below], largest),
        Half::Below { beside } => below_row::<S, W>(&rows[y..y + 6], beside, largest),
        Half::Middle => match sums {
            Some(sums) => middle_row::<S, W>(sums, y, largest),
            None => [S::default(); W],
        },
        Half::Whole { beside, below } => {
            let mut row = [S::default(); W];
            row.copy_from_slice(&rows[y + BEFORE + below][BEFORE + beside..BEFORE + beside + W]);
            row
        }
    }
}

#[inline(always)]
fn filter<S: Sample, const W: usize>(
    rows: &[[S; STRIDE]],
    kinds: (Half, Option<Half>),
    target: &mut [S],
    stride: usize,
    height: usize,
    largest: i32,
) {
    let sums = if matches!(kinds.0, Half::Middle) {
        Some(sums::<S, W>(rows, height))
    } else {
        None
    };
    for (y, target) in target.chunks_mut(stride).take(height).enumerate() {
        let mut row = row_of::<S, W>(rows, sums.as_ref(), kinds.0, y, largest);
        if let Some(second) = kinds.1 {
            let other = row_of::<S, W>(rows, sums.as_ref(), second, y, largest);
            for x in 0..W {
                row[x] = S::new((row[x].get() + other[x].get() + 1) >> 1);
            }
        }
        target[..W].copy_from_slice(&row);
    }
}

/// Table 8-12: the samples whose average is the one at a quarter position, by its horizontal and vertical fraction.
fn kinds(x: usize, y: usize) -> (Half, Option<Half>) {
    let beside = Half::Beside { below: y / 2 };
    let below = Half::Below { beside: x / 2 };
    match (x, y) {
        (0, 0) => (Half::Whole { beside: 0, below: 0 }, None),
        (2, 0) => (beside, None),
        (0, 2) => (below, None),
        (2, 2) => (Half::Middle, None),
        (_, 0) => (
            beside,
            Some(Half::Whole {
                beside: x / 2,
                below: 0,
            }),
        ),
        (0, _) => (
            below,
            Some(Half::Whole {
                beside: 0,
                below: y / 2,
            }),
        ),
        (2, _) => (Half::Middle, Some(beside)),
        (_, 2) => (Half::Middle, Some(below)),
        _ => (beside, Some(below)),
    }
}

#[inline(always)]
fn luma_portable<S: Sample>(
    rows: &[[S; STRIDE]],
    fraction: (usize, usize),
    target: &mut [S],
    stride: usize,
    size: (usize, usize),
    largest: i32,
) {
    let kinds = kinds(fraction.0, fraction.1);
    match size.0 {
        16 => filter::<S, 16>(rows, kinds, target, stride, size.1, largest),
        8 => filter::<S, 8>(rows, kinds, target, stride, size.1, largest),
        _ => filter::<S, 4>(rows, kinds, target, stride, size.1, largest),
    }
}

/// Writes a block of luma whose place in the reference picture has these fractions in quarters. `rows` begin two samples
/// above and to the left of it.
pub(crate) fn luma<S: Sample>(
    rows: &[[S; STRIDE]],
    fraction: (usize, usize),
    target: &mut [S],
    stride: usize,
    size: (usize, usize),
    largest: i32,
) {
    #[cfg(target_arch = "x86_64")]
    if let (Some(rows), Some(target)) = (S::bytes(rows.as_flattened()), S::bytes_mut(target))
        && has_avx2()
    {
        let kinds = kinds(fraction.0, fraction.1);
        // SAFETY: the processor was just asked for these features.
        return unsafe { avx2::luma(rows.as_chunks().0, kinds, target, stride, size) };
    }
    with_avx2!(luma_portable::<S: Sample>(
        rows: &[[S; STRIDE]],
        fraction: (usize, usize),
        target: &mut [S],
        stride: usize,
        size: (usize, usize),
        largest: i32,
    ));
}

#[inline(always)]
fn chroma_rows<S: Sample, const W: usize>(
    rows: &[[S; STRIDE]],
    (x, y): (usize, usize),
    target: &mut [S],
    stride: usize,
    height: usize,
) {
    const FRACTION: u32 = 6;
    let [x, y] = [x as i32, y as i32];
    let factors = [(8 - x) * (8 - y), x * (8 - y), (8 - x) * y, x * y].map(S::Coefficient::new);
    let half = S::Coefficient::new(1 << (FRACTION - 1));
    for (pair, target) in rows.windows(2).zip(target.chunks_mut(stride)).take(height) {
        let (upper, lower) = (&pair[0], &pair[1]);
        let mut row = [S::default(); W];
        for x in 0..W {
            let left = sample(upper[x])
                .times(factors[0])
                .plus(sample(lower[x]).times(factors[2]));
            let right = sample(upper[x + 1])
                .times(factors[1])
                .plus(sample(lower[x + 1]).times(factors[3]));
            row[x] = S::new(left.plus(right).plus(half).shifted::<FRACTION>().get());
        }
        target[..W].copy_from_slice(&row);
    }
}

#[inline(always)]
fn chroma_portable<S: Sample>(
    rows: &[[S; STRIDE]],
    fraction: (usize, usize),
    target: &mut [S],
    stride: usize,
    size: (usize, usize),
) {
    match size.0 {
        8 => chroma_rows::<S, 8>(rows, fraction, target, stride, size.1),
        4 => chroma_rows::<S, 4>(rows, fraction, target, stride, size.1),
        _ => chroma_rows::<S, 2>(rows, fraction, target, stride, size.1),
    }
}

/// Writes a block of chroma, clause 8.4.2.2.2, with fractions in eighths. `rows` begin at the block and have one more
/// row and column.
pub(crate) fn chroma<S: Sample>(
    rows: &[[S; STRIDE]],
    fraction: (usize, usize),
    target: &mut [S],
    stride: usize,
    size: (usize, usize),
) {
    #[cfg(target_arch = "x86_64")]
    if let (Some(rows), Some(target)) = (S::bytes(rows.as_flattened()), S::bytes_mut(target))
        && has_avx2()
    {
        let fraction = [fraction.0 as i16, fraction.1 as i16];
        // SAFETY: the processor was just asked for these features.
        return unsafe { avx2::chroma(rows.as_chunks().0, fraction, target, stride, size) };
    }
    with_avx2!(chroma_portable::<S: Sample>(
        rows: &[[S; STRIDE]],
        fraction: (usize, usize),
        target: &mut [S],
        stride: usize,
        size: (usize, usize),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slope() -> Vec<[u8; STRIDE]> {
        (0..LARGEST)
            .map(|y| std::array::from_fn(|x| (4 * x + 2 * y + 10) as u8))
            .collect()
    }

    #[test]
    fn a_slope_stays_one_at_every_fraction() {
        let rows = slope();
        for (x, y) in (0..4).flat_map(|x| (0..4).map(move |y| (x, y))) {
            for width in [4, 8, 16] {
                let mut target = [0; 16 * 16];
                luma(&rows, (x, y), &mut target, 16, (width, 8), 255);
                for (index, &value) in target
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| index % 16 < width)
                    .take(8 * width)
                {
                    let (column, row) = (index % 16, index / 16);
                    // four times the exact value
                    let exact = 4 * (4 * (column + 2) + 2 * (row + 2) + 10) + 4 * x + 2 * y;
                    assert!(
                        (4 * usize::from(value)).abs_diff(exact) <= 4,
                        "{x} {y} {width}: {value} {exact}"
                    );
                }
            }
        }
    }

    #[test]
    fn chroma_is_weighted_by_distance() {
        let rows = slope();
        let mut target = [0; 64];
        chroma(&rows, (4, 4), &mut target, 8, (8, 8));
        assert_eq!(target[..3], [13, 17, 21]);
        assert_eq!(target[8], 15);
    }

    #[test]
    fn portable_code_does_the_same() {
        let mut state = 1_u32;
        let rows: Vec<[u8; STRIDE]> = (0..LARGEST)
            .map(|_| {
                std::array::from_fn(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    // mostly the ends of the range
                    [0, u8::MAX, (state >> 24) as u8][(state >> 16) as usize % 3]
                })
            })
            .collect();
        for (width, height) in [(16, 16), (16, 8), (8, 16), (8, 4), (4, 8), (4, 4)] {
            let size = (width, height);
            for fraction in (0..4).flat_map(|x| (0..4).map(move |y| (x, y))) {
                let (mut fast, mut plain) = ([0; 256], [0; 256]);
                luma(&rows, fraction, &mut fast, 16, size, 255);
                luma_portable(&rows, fraction, &mut plain, 16, size, 255);
                assert_eq!(fast, plain, "{fraction:?} {size:?}");
            }
            let size = (width / 2, height / 2);
            for fraction in (0..8).flat_map(|x| (0..8).map(move |y| (x, y))) {
                let (mut fast, mut plain) = ([0; 64], [0; 64]);
                chroma(&rows, fraction, &mut fast, 8, size);
                chroma_portable(&rows, fraction, &mut plain, 8, size);
                assert_eq!(fast, plain, "{fraction:?} {size:?}");
            }
        }
    }
}
