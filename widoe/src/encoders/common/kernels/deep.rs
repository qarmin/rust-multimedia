//! The same functions for samples of 10 bits, written so that the compiler makes good use of AVX2 for them.

#![allow(
    clippy::inline_always,
    clippy::allow_attributes,
    reason = "only code that is inlined into a function with target features is compiled for them"
)]

use super::Block;

/// Samples of a row that are worked on at once, where there are as many.
const LANES: usize = 16;
/// Side of a block that is transformed.
const SIDE: usize = 4;

/// Compiles a function twice and runs the one for the processor.
macro_rules! with_avx2 {
    ($any:ident($($name:ident: $type:ty),*) $(-> $output:ty)?) => {{
        #[cfg(target_arch = "x86_64")]
        {
            #[target_feature(enable = "avx2")]
            fn faster($($name: $type),*) $(-> $output)? {
                $any($($name),*)
            }
            if is_x86_feature_detected!("avx2") {
                // SAFETY: the processor has AVX2
                return unsafe { faster($($name),*) };
            }
        }
        $any($($name),*)
    }};
}

#[inline(always)]
fn row<const N: usize>(block: Block<'_, u16>, x: usize, y: usize) -> &[u16; N] {
    block.0[y * block.1 + x..].first_chunk().expect("a whole row")
}

/// [`sad`](super::sad), but never too small.
pub fn sad(a: Block<u16>, b: Block<u16>, size: (usize, usize), limit: u32) -> u32 {
    with_avx2!(sad_any(a: Block<u16>, b: Block<u16>, size: (usize, usize), limit: u32) -> u32)
}

#[inline(always)]
fn sad_any(a: Block<u16>, b: Block<u16>, (width, height): (usize, usize), limit: u32) -> u32 {
    /// Rows between two looks at the limit.
    const ROWS: usize = 8;
    let mut sum = 0;
    for top in (0..height).step_by(ROWS) {
        let rows = top..height.min(top + ROWS);
        sum += match width {
            64 => sad_rows::<64>(a, b, rows),
            32 => sad_rows::<32>(a, b, rows),
            16 => sad_rows::<16>(a, b, rows),
            8 => sad_rows::<8>(a, b, rows),
            _ => (0..width)
                .step_by(SIDE)
                .map(|x| sad_rows::<SIDE>((&a.0[x..], a.1), (&b.0[x..], b.1), rows.clone()))
                .sum(),
        };
        if sum >= limit {
            break;
        }
    }
    sum
}

#[inline(always)]
fn sad_rows<const WIDTH: usize>(a: Block<u16>, b: Block<u16>, rows: std::ops::Range<usize>) -> u32 {
    let mut sum = 0;
    for y in rows {
        let differences = row::<WIDTH>(a, 0, y).iter().zip(row::<WIDTH>(b, 0, y));
        // 64 differences of 10 bits fit into 16 bits
        let of_row = differences.fold(0_u16, |sum, (&a, &b)| sum.wrapping_add(a.abs_diff(b)));
        sum += u32::from(of_row);
    }
    sum
}

/// Half the sum of the absolute values of the Hadamard transforms of the 4x4 blocks of four rows of differences.
#[inline(always)]
fn satd_of_rows<const WIDTH: usize>(rows: [[i16; WIDTH]; SIDE]) -> u32 {
    let mut columns = [[0_i16; WIDTH]; SIDE];
    for x in 0..WIDTH {
        let [a, b, c, d] = rows.map(|row| row[x]);
        let (s0, s1, d0, d1) = (a + d, b + c, a - d, b - c);
        columns[0][x] = s0 + s1;
        columns[1][x] = d0 + d1;
        columns[2][x] = s0 - s1;
        columns[3][x] = d0 - d1;
    }
    let mut sum = 0;
    for row in &columns {
        for four in row.as_chunks::<SIDE>().0 {
            let [a, b, c, d] = four.map(i32::from);
            let (s0, s1, d0, d1) = (a + d, b + c, a - d, b - c);
            // |x + y| + |x - y| is twice the larger one, which leaves out the half of the result
            sum += s0.abs().max(s1.abs()) + d0.abs().max(d1.abs());
        }
    }
    sum as u32
}

#[inline(always)]
fn satd_within<const WIDTH: usize>(
    a: Block<u16>,
    b: Block<u16>,
    other: Option<Block<u16>>,
    (width, height): (usize, usize),
) -> u32 {
    let mut sum = 0;
    for y in (0..height).step_by(SIDE) {
        for x in (0..width).step_by(WIDTH) {
            sum += satd_of_rows::<WIDTH>(std::array::from_fn(|index| {
                let (a, b) = (row::<WIDTH>(a, x, y + index), row::<WIDTH>(b, x, y + index));
                if let Some(other) = other {
                    let other = row::<WIDTH>(other, x, y + index);
                    return std::array::from_fn(|x| a[x] as i16 - ((b[x] + other[x] + 1) >> 1) as i16);
                }
                std::array::from_fn(|x| a[x] as i16 - b[x] as i16)
            }));
        }
    }
    sum
}

#[inline(always)]
fn satd_any(a: Block<u16>, b: Block<u16>, other: Option<Block<u16>>, size: (usize, usize)) -> u32 {
    match size.0 {
        4 => satd_within::<4>(a, b, other, size),
        8 => satd_within::<8>(a, b, other, size),
        _ => satd_within::<LANES>(a, b, other, size),
    }
}

fn satd_of(a: Block<u16>, b: Block<u16>, other: Option<Block<u16>>, size: (usize, usize)) -> u32 {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2")
        && size.1.is_multiple_of(8)
        && (size.0.is_multiple_of(LANES) || size.0 == 8 && size.1.is_multiple_of(LANES))
    {
        // SAFETY: the processor has AVX2
        return unsafe { super::avx2::satd_deep(a, b, other, size) };
    }
    with_avx2!(satd_any(a: Block<u16>, b: Block<u16>, other: Option<Block<u16>>, size: (usize, usize)) -> u32)
}

/// Described at [`satd`](super::satd).
pub fn satd(a: Block<u16>, b: Block<u16>, size: (usize, usize)) -> u32 {
    satd_of(a, b, None, size)
}

/// Sides may also be four, as everywhere here.
pub fn satd_of_any(a: Block<u16>, b: Block<u16>, size: (usize, usize)) -> u32 {
    satd_of(a, b, None, size)
}

pub fn satd_of_average(source: Block<u16>, first: Block<u16>, second: Block<u16>, size: (usize, usize)) -> u32 {
    satd_of(source, first, Some(second), size)
}

/// Differences of two blocks without gaps, and the sum of their squares.
pub fn residual(a: Block<u16>, b: Block<u16>, size: (usize, usize), out: &mut [i16]) -> u32 {
    with_avx2!(residual_any(a: Block<u16>, b: Block<u16>, size: (usize, usize), out: &mut [i16]) -> u32)
}

#[inline(always)]
fn residual_any(a: Block<u16>, b: Block<u16>, (width, height): (usize, usize), out: &mut [i16]) -> u32 {
    let mut sum = 0_u32;
    for (y, out) in out.chunks_exact_mut(width).take(height).enumerate() {
        let rows = a.0[y * a.1..][..width].iter().zip(&b.0[y * b.1..][..width]);
        for (to, (&a, &b)) in out.iter_mut().zip(rows) {
            *to = a as i16 - b as i16;
        }
        let squares = out.iter().map(|&value| i32::from(value) * i32::from(value));
        // 64x64 differences of 10 bits just fit
        sum += squares.fold(0, |sum: i32, square| sum.wrapping_add(square)) as u32;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::common::kernels as bytes;

    const STRIDE: usize = 67;

    fn samples(seed: u32, highest: u16) -> Vec<u16> {
        let mut state = seed;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            [0, highest, (state >> 16) as u16 & highest][(state >> 26) as usize % 3]
        };
        (0..STRIDE * 64).map(|_| next()).collect()
    }

    #[test]
    fn small_samples_give_what_bytes_do() {
        let large = [1, 2, 3].map(|seed| samples(seed, 255));
        let small = large
            .each_ref()
            .map(|samples| samples.iter().map(|&sample| sample as u8).collect::<Vec<_>>());
        let [a, b, c] = large.each_ref().map(|samples| (&samples[..], STRIDE));
        let [d, e, f] = small.each_ref().map(|samples| (&samples[..], STRIDE));
        for size in [(4, 4), (4, 16), (8, 4), (16, 4), (8, 8), (16, 8), (32, 64), (64, 64)] {
            assert_eq!(satd_of_any(a, b, size), bytes::satd_of_any(d, e, size), "{size:?}");
            let area = size.0 * size.1;
            let mut results = [vec![0; area], vec![0; area]];
            assert_eq!(
                residual(a, b, size, &mut results[0]),
                bytes::residual(d, e, size, &mut results[1])
            );
            assert_eq!(results[0], results[1]);
            if size.0 < 8 || size.1 < 8 {
                continue;
            }
            assert_eq!(satd(a, b, size), bytes::satd(d, e, size));
            assert_eq!(satd_of_average(a, b, c, size), bytes::satd_of_average(d, e, f, size));
            assert_eq!(sad(a, b, size, u32::MAX), bytes::sad(d, e, size, u32::MAX));
        }
    }

    #[test]
    fn all_processors_get_the_same_from_the_largest_samples() {
        let [a, b, c] = [4, 5, 6].map(|seed| samples(seed, 1023));
        let [a, b, c] = [&a, &b, &c].map(|samples| (&samples[..], STRIDE));
        for size in [(8, 8), (8, 16), (16, 8), (16, 32), (32, 16), (64, 64)] {
            assert_eq!(sad(a, b, size, u32::MAX), sad_any(a, b, size, u32::MAX));
            assert_eq!(sad(a, b, size, 5000), sad_any(a, b, size, 5000));
            assert_eq!(satd(a, b, size), satd_any(a, b, None, size));
            assert_eq!(satd_of_average(a, b, c, size), satd_any(a, b, Some(c), size));
        }
        let (dark, bright) = ([0_u16; 4096], [1023_u16; 4096]);
        let (dark, bright) = ((&dark[..], 64), (&bright[..], 64));
        assert_eq!(sad(dark, bright, (64, 64), u32::MAX), 4096 * 1023);
        assert_eq!(satd(dark, bright, (64, 64)), 256 * 8 * 1023);
        assert_eq!(residual(dark, bright, (64, 64), &mut [0; 4096]), 4096 * 1023 * 1023);
    }
}
