//! Differences between blocks of samples, the inner loops of every search. Blocks are given from their first sample on, with the distance of
//! their rows.

#![expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "rows passed by value go through general registers byte by byte"
)]

#[cfg(target_arch = "x86_64")]
mod avx2;
pub mod deep;
mod whole;

pub use whole::residual;
use wide::{i16x8, u8x16};

const SIDE: usize = 8;

pub type Block<'a, S = u8> = (&'a [S], usize);

#[inline]
fn row<const W: usize>(block: Block, index: usize) -> [u8; W] {
    block.0[index * block.1..].first_chunk::<W>().copied().unwrap_or([0; W])
}

/// Sums of the absolute differences of the four quadrants of two blocks of 16x16 samples.
pub fn quadrant_sads(a: Block, b: Block) -> [u32; 4] {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has AVX2
        return unsafe { avx2::quadrant_sads(a, b) };
    }
    quadrant_sads_by_rows(a, b)
}

/// Sum of the absolute differences of two blocks, each given from its first sample on with the distance of its rows. From `limit` on the
/// result may be too small, but not below it. Sides are multiples of eight.
pub fn sad(a: Block, b: Block, size: (usize, usize), limit: u32) -> u32 {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has AVX2
        return unsafe { avx2::sad(a, b, size, limit) };
    }
    whole::sad(a, b, size, limit)
}

fn quadrant_sads_by_rows(a: Block, b: Block) -> [u32; 4] {
    let mut sums = [0; 4];
    for (y, (a, b)) in a.0.chunks(a.1).zip(b.0.chunks(b.1)).take(2 * SIDE).enumerate() {
        let (Some(a), Some(b)) = (a.first_chunk::<16>(), b.first_chunk::<16>()) else {
            break;
        };
        let ((a_left, a_right), (b_left, b_right)) = (halves(a), halves(b));
        let below = y / SIDE * 2;
        sums[below] += difference(a_left, b_left);
        sums[below + 1] += difference(a_right, b_right);
    }
    sums
}

#[inline]
fn halves(row: &[u8; 16]) -> (&[u8; SIDE], &[u8; SIDE]) {
    const MISSING: &[u8; SIDE] = &[0; SIDE];
    (
        row.first_chunk().unwrap_or(MISSING),
        row.last_chunk().unwrap_or(MISSING),
    )
}

#[inline]
fn difference(a: &[u8; SIDE], b: &[u8; SIDE]) -> u32 {
    a.iter().zip(b).map(|(&a, &b)| u32::from(a.abs_diff(b))).sum()
}

/// The Hadamard transform of all columns of the upper and of the lower four rows.
#[inline]
fn hadamard_columns(rows: [i16x8; 8]) -> [i16x8; 8] {
    let four = |a: i16x8, b: i16x8, c: i16x8, d: i16x8| {
        let (s0, s1, d0, d1) = (a + d, b + c, a - d, b - c);
        [s0 + s1, d0 + d1, s0 - s1, d0 - d1]
    };
    let [a, b, c, d, e, f, g, h] = rows;
    let ([a, b, c, d], [e, f, g, h]) = (four(a, b, c, d), four(e, f, g, h));
    [a, b, c, d, e, f, g, h]
}

/// Eight samples as numbers of 16 bits.
#[inline]
pub fn widen(samples: &[u8; SIDE]) -> i16x8 {
    let mut both = [0; 2 * SIDE];
    both[..SIDE].copy_from_slice(samples);
    i16x8::from_u8x16_low(u8x16::from(both))
}

#[inline]
fn satd_8x8(a: Block, b: Block) -> u32 {
    let mut rows = [i16x8::ZERO; SIDE];
    for ((to, a), b) in rows.iter_mut().zip(a.0.chunks(a.1)).zip(b.0.chunks(b.1)) {
        if let (Some(a), Some(b)) = (a.first_chunk(), b.first_chunk()) {
            *to = widen(a) - widen(b);
        }
    }
    let turned = hadamard_columns(i16x8::transpose(hadamard_columns(rows)));
    let ones = i16x8::splat(1);
    let sums = turned.iter().map(|row| row.abs().dot(ones)).reduce(|a, b| a + b);
    sums.map_or(0, |sums| sums.reduce_add() as u32) / 2
}

/// Half the sum of the absolute values of the Hadamard transforms of the 4x4 blocks of the difference, a better guess of its bits than the
/// sum of differences. Sides are multiples of eight.
pub fn satd(a: Block, b: Block, size: (usize, usize)) -> u32 {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has AVX2
        return unsafe { avx2::satd(a, b, None, size) };
    }
    satd_of_blocks(a, b, size)
}

/// The same for blocks whose sides may also be four.
pub fn satd_of_any(a: Block, b: Block, size: (usize, usize)) -> u32 {
    if size.0 >= SIDE && size.1 >= SIDE {
        return satd(a, b, size);
    }
    let four = |from: Block, x: usize, y: usize| {
        let mut out = [0; 16];
        for (index, to) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *to = row((&from.0[x..], from.1), y + index);
        }
        out
    };
    let places = (0..size.1)
        .step_by(4)
        .flat_map(|y| (0..size.0).step_by(4).map(move |x| (x, y)));
    places.map(|(x, y)| satd4(&four(a, x, y), &four(b, x, y))).sum()
}

/// Side of the largest block that is averaged at once.
const AVERAGED: usize = 16;

/// The same as `satd` against the rounded average of two blocks.
pub fn satd_of_average(source: Block, first: Block, second: Block, size: (usize, usize)) -> u32 {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has AVX2
        return unsafe { avx2::satd(source, first, Some(second), size) };
    }
    satd_of_average_in_parts(source, first, second, size)
}

fn satd_of_average_in_parts(source: Block, first: Block, second: Block, (width, height): (usize, usize)) -> u32 {
    let mut mean = [0; AVERAGED * AVERAGED];
    let mut sum = 0;
    for y in (0..height).step_by(AVERAGED) {
        for x in (0..width).step_by(AVERAGED) {
            let [source, first, second] =
                [source, first, second].map(|(samples, stride)| (&samples[y * stride + x..], stride));
            let size = (AVERAGED.min(width - x), AVERAGED.min(height - y));
            average(first, second, size, &mut mean);
            sum += satd_of_blocks(source, (&mean, AVERAGED), size);
        }
    }
    sum
}

/// The sum of the differences of two blocks of 16x16 samples and the sum of their squares.
pub fn differences_16x16(a: Block, b: Block) -> (i32, u32) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has AVX2
        return unsafe { avx2::differences_16x16(a, b) };
    }
    differences_by_rows(a, b)
}

fn differences_by_rows(a: Block, b: Block) -> (i32, u32) {
    let (mut sum, mut squares) = (0, 0);
    for y in 0..2 * SIDE {
        let (a, b) = (row::<16>(a, y), row::<16>(b, y));
        for (a, b) in a.into_iter().zip(b) {
            sum += i32::from(a) - i32::from(b);
            squares += u32::from(a.abs_diff(b)).pow(2);
        }
    }
    (sum, squares)
}

fn satd_of_blocks(a: Block, b: Block, (width, height): (usize, usize)) -> u32 {
    let mut sum = 0;
    for y in (0..height).step_by(SIDE) {
        for x in (0..width).step_by(SIDE) {
            sum += satd_8x8((&a.0[y * a.1 + x..], a.1), (&b.0[y * b.1 + x..], b.1));
        }
    }
    sum
}

/// `satd` of one block of 4x4 samples.
pub fn satd4(a: &[u8; 16], b: &[u8; 16]) -> u32 {
    let mut rows: [[i32; 4]; 4] =
        std::array::from_fn(|y| std::array::from_fn(|x| i32::from(a[y * 4 + x]) - i32::from(b[y * 4 + x])));
    for _ in 0..2 {
        let [a, b, c, d] = rows;
        let columns: [[i32; 4]; 4] = std::array::from_fn(|x| {
            let (s0, s1, d0, d1) = (a[x] + d[x], b[x] + c[x], a[x] - d[x], b[x] - c[x]);
            [s0 + s1, d0 + d1, s0 - s1, d0 - d1]
        });
        rows = columns;
    }
    rows.as_flattened()
        .iter()
        .map(|value| value.unsigned_abs())
        .sum::<u32>()
        / 2
}

/// Rounded average of two blocks of `N` samples a row.
fn average_rows<const N: usize>(a: Block, b: Block, height: usize, out: &mut [u8]) {
    for (y, line) in out.as_chunks_mut::<16>().0.iter_mut().take(height).enumerate() {
        let (a, b) = (row::<N>(a, y), row::<N>(b, y));
        for ((to, a), b) in line.iter_mut().zip(a).zip(b) {
            *to = ((u16::from(a) + u16::from(b) + 1) >> 1) as u8;
        }
    }
}

/// Rounded average of two blocks, 8 or 16 samples wide, into rows of 16 samples.
pub fn average(a: Block, b: Block, (width, height): (usize, usize), out: &mut [u8]) {
    if width == 16 {
        average_rows::<16>(a, b, height, out);
    } else {
        average_rows::<8>(a, b, height, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn differences_of_flat_blocks() {
        let (a, b) = ([90_u8; 256], [100_u8; 256]);
        assert_eq!(quadrant_sads((&a, 16), (&b, 16)), [640; 4]);
        // only the first coefficient of every 4x4 block is left
        assert_eq!(satd((&a, 16), (&b, 16), (16, 8)), 8 * 80);
        assert_eq!(satd4(&[90; 16], &[100; 16]), 80);
        assert_eq!(satd_of_any((&a, 16), (&b, 16), (4, 16)), 4 * 80);
        assert_eq!(satd_of_any((&a, 16), (&b, 16), (16, 8)), 8 * 80);
    }

    #[test]
    fn every_way_to_transform_agrees() {
        let samples = |factor: usize| -> Vec<u8> {
            (0..20 * 16)
                .map(|index| {
                    let noise = index * index * factor % 1021;
                    if noise.is_multiple_of(5) {
                        255 * (noise % 2) as u8
                    } else {
                        noise as u8
                    }
                })
                .collect()
        };
        let (a, b, c) = (samples(7), samples(13), samples(29));
        let (wide, other) = (samples(5).repeat(16), samples(3).repeat(16));
        for (width, height) in [8, 16, 32, 64]
            .into_iter()
            .flat_map(|width| [8, 16, 64].map(|height| (width, height)))
        {
            let (a, b) = ((&wide[3..], 66), (&other[..], 70));
            for limit in [u32::MAX, 5000] {
                let size = (width, height);
                assert_eq!(sad(a, b, size, limit), whole::sad(a, b, size, limit));
            }
        }
        for size in [(8, 8), (8, 16), (16, 8), (16, 16)] {
            let [a, b, c] = [&a, &b, &c].map(|samples| (&samples[1..], 20));
            assert_eq!(satd(a, b, size), satd_of_blocks(a, b, size));
            let mut mean = [0; 256];
            average(b, c, size, &mut mean);
            assert_eq!(satd_of_average(a, b, c, size), satd_of_blocks(a, (&mean, 16), size));
        }
        for size in [(8, 8), (32, 16), (64, 32), (64, 64)] {
            let [a, b, c] = [(&wide[3..], 66), (&other[..], 70), (&wide[..], 70)];
            assert_eq!(
                satd_of_average(a, b, c, size),
                satd_of_average_in_parts(a, b, c, size),
                "{size:?}"
            );
        }
        let (a, b) = ((&a[3..], 20), (&b[..], 20));
        assert_eq!(quadrant_sads(a, b), quadrant_sads_by_rows(a, b));
        assert_eq!(differences_16x16(a, b), differences_by_rows(a, b));
        let (black, white) = ([0; 256], [255; 256]);
        assert_eq!(
            differences_16x16((&black, 16), (&white, 16)),
            (-255 * 256, 255 * 255 * 256)
        );
    }

    #[test]
    fn both_transforms_agree() {
        let a: [u8; 64] = std::array::from_fn(|index| (index * 37 % 251) as u8);
        let b: [u8; 64] = std::array::from_fn(|index| (index * index % 239) as u8);
        let part = |from: &[u8; 64], index: usize| -> [u8; 16] {
            std::array::from_fn(|at| from[(index / 2 * 4 + at / 4) * 8 + index % 2 * 4 + at % 4])
        };
        let sum: u32 = (0..4).map(|index| satd4(&part(&a, index), &part(&b, index))).sum();
        assert!(satd((&a, 8), (&b, 8), (8, 8)).abs_diff(sum) <= 4);
    }
}
