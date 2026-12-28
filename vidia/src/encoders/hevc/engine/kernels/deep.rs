//! The same loops for samples of 10 bits, written so that the compiler makes good use of AVX2 for them.

use super::{Samples, Size};

/// The largest sample.
pub const HIGHEST: i16 = 1023;

#[inline(always)]
fn row<const WIDTH: usize>((samples, stride): Samples<'_, u16>, y: usize) -> &[u16; WIDTH] {
    samples[y * stride..].first_chunk().expect("a whole row")
}

/// Of two rows of up to 4096 samples.
#[inline(always)]
fn squares(one: &[u16], other: &[u16]) -> u32 {
    let differences = one.iter().zip(other).map(|(&one, &other)| one as i16 - other as i16);
    let squares = differences.map(|difference| i32::from(difference) * i32::from(difference));
    squares.fold(0_u32, |sum, square| sum.wrapping_add(square as u32))
}

pub fn squared_error(one: Samples<u16>, other: Samples<u16>, (width, height): Size) -> u32 {
    by_width!(
        width,
        squared_error_of(one: Samples<u16>, other: Samples<u16>, height: usize) -> u32
    )
}

#[inline(always)]
fn squared_error_of<const WIDTH: usize>(one: Samples<u16>, other: Samples<u16>, height: usize) -> u32 {
    (0..height)
        .map(|y| squares(row::<WIDTH>(one, y), row::<WIDTH>(other, y)))
        .sum()
}

pub fn squared_error_of_rows(one: &[u16], other: &[u16]) -> u32 {
    crate::decoders::common::with_avx2!(squares(one: &[u16], other: &[u16]) -> u32)
}

/// Sum of the absolute differences.
#[inline]
pub fn difference(one: Samples<u16>, other: Samples<u16>, size: Size) -> u32 {
    difference_to_mean(one, [Some(other), None, None], size)
}

pub fn difference_to_mean(source: Samples<u16>, blocks: [Option<Samples<u16>>; 3], (width, height): Size) -> u32 {
    #[cfg(target_arch = "x86_64")]
    if width >= 4 && crate::decoders::common::simd::has_avx2() {
        // SAFETY: the processor was just asked for these features.
        return unsafe {
            match width {
                4 => super::avx2_deep::difference::<4>(source, blocks, height),
                8 => super::avx2_deep::difference::<8>(source, blocks, height),
                16 => super::avx2_deep::difference::<16>(source, blocks, height),
                32 => super::avx2_deep::difference::<32>(source, blocks, height),
                _ => super::avx2_deep::difference::<64>(source, blocks, height),
            }
        };
    }
    difference_portable(source, blocks, (width, height))
}

fn difference_portable(source: Samples<u16>, blocks: [Option<Samples<u16>>; 3], (width, height): Size) -> u32 {
    by_width!(
        width,
        difference_of(source: Samples<u16>, blocks: [Option<Samples<u16>>; 3], height: usize) -> u32
    )
}

#[inline(always)]
fn difference_of<const WIDTH: usize>(source: Samples<u16>, blocks: [Option<Samples<u16>>; 3], height: usize) -> u32 {
    let mut sum = 0;
    for y in 0..height {
        let mut rows = blocks.iter().flatten().map(|&block| row::<WIDTH>(block, y));
        let mut mean = rows.next().copied().unwrap_or([0; WIDTH]);
        for row in rows {
            for (mean, &sample) in mean.iter_mut().zip(row) {
                *mean = (*mean + sample + 1) >> 1;
            }
        }
        let differences = row::<WIDTH>(source, y)
            .iter()
            .zip(&mean)
            .map(|(&source, &mean)| source.abs_diff(mean));
        // 64 differences of 10 bits fit into 16 bits
        sum += u32::from(differences.fold(0_u16, u16::wrapping_add));
    }
    sum
}

pub fn transformed_difference(one: Samples<u16>, other: Samples<u16>, (width, height): Size) -> u32 {
    by_width!(
        width,
        transformed_difference_of(one: Samples<u16>, other: Samples<u16>, height: usize) -> u32
    )
}

#[inline(always)]
fn transformed_difference_of<const WIDTH: usize>(one: Samples<u16>, other: Samples<u16>, height: usize) -> u32 {
    let mut sum = 0;
    for top in (0..height).step_by(4) {
        let rows: [[i16; WIDTH]; 4] = std::array::from_fn(|y| {
            let (one, other) = (row::<WIDTH>(one, top + y), row::<WIDTH>(other, top + y));
            std::array::from_fn(|x| one[x] as i16 - other[x] as i16)
        });
        let mut columns = [[0_i16; WIDTH]; 4];
        for x in 0..WIDTH {
            let [a, b, c, d] = rows.map(|row| row[x]);
            let (s0, s1, d0, d1) = (a + d, b + c, a - d, b - c);
            columns[0][x] = s0 + s1;
            columns[1][x] = d0 + d1;
            columns[2][x] = s0 - s1;
            columns[3][x] = d0 - d1;
        }
        for row in &columns {
            for four in row.as_chunks::<4>().0 {
                let [a, b, c, d] = four.map(i32::from);
                let (s0, s1, d0, d1) = (a + d, b + c, a - d, b - c);
                // |x + y| + |x - y| is twice the larger one, which leaves out the half of the result
                sum += s0.abs().max(s1.abs()) + d0.abs().max(d1.abs());
            }
        }
    }
    sum as u32
}

pub fn residual(source: Samples<u16>, prediction: Samples<u16>, (width, height): Size, output: &mut [i16]) {
    by_width!(
        width,
        residual_of(source: Samples<u16>, prediction: Samples<u16>, height: usize, output: &mut [i16])
    );
}

#[inline(always)]
fn residual_of<const WIDTH: usize>(source: Samples<u16>, prediction: Samples<u16>, height: usize, output: &mut [i16]) {
    for (y, output) in output.as_chunks_mut::<WIDTH>().0.iter_mut().take(height).enumerate() {
        let (source, prediction) = (row::<WIDTH>(source, y), row::<WIDTH>(prediction, y));
        for ((output, &source), &prediction) in output.iter_mut().zip(source).zip(prediction) {
            *output = source as i16 - prediction as i16;
        }
    }
}

pub fn add(prediction: &[u16], residual: &[i16], output: &mut [u16]) {
    crate::decoders::common::with_avx2!(add_all(prediction: &[u16], residual: &[i16], output: &mut [u16]));
}

#[inline(always)]
fn add_all(prediction: &[u16], residual: &[i16], output: &mut [u16]) {
    for ((output, &prediction), &residual) in output.iter_mut().zip(prediction).zip(residual) {
        *output = (prediction as i16).saturating_add(residual).clamp(0, HIGHEST) as u16;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::hevc::engine::kernels as bytes;

    #[test]
    fn small_samples_give_what_bytes_do() {
        const STRIDE: usize = 67;
        let mut state = 1_u32;
        let mut random = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            [0, 255, (state >> 16) as u8][(state >> 26) as usize % 3]
        };
        let small: [Vec<u8>; 4] = std::array::from_fn(|_| (0..STRIDE * 64).map(|_| random()).collect());
        let large = small
            .each_ref()
            .map(|samples| samples.iter().map(|&sample| u16::from(sample)).collect::<Vec<_>>());
        let small = small.each_ref().map(|samples| (&samples[..], STRIDE));
        let large = large.each_ref().map(|samples| (&samples[..], STRIDE));
        for size in [(2, 4), (4, 4), (8, 4), (16, 32), (32, 16), (64, 64)] {
            assert_eq!(
                squared_error(large[0], large[1], size),
                bytes::squared_error(small[0], small[1], size)
            );
            if size.0 >= 4 {
                assert_eq!(
                    transformed_difference(large[0], large[1], size),
                    bytes::transformed_difference(small[0], small[1], size)
                );
            }
            for used in [
                [true, false, false],
                [true, true, false],
                [true, true, true],
                [true, false, true],
            ] {
                let blocks = |index: usize| used[index].then_some(index + 1);
                assert_eq!(
                    difference_to_mean(
                        large[0],
                        std::array::from_fn(|index| blocks(index).map(|index| large[index])),
                        size
                    ),
                    bytes::difference_to_mean(
                        small[0],
                        std::array::from_fn(|index| blocks(index).map(|index| small[index])),
                        size
                    )
                );
            }
            if size.0 <= 32 {
                let mut results = [vec![0; size.0 * size.1], vec![0; size.0 * size.1]];
                residual(large[0], large[1], size, &mut results[0]);
                bytes::residual(small[0], small[1], size, &mut results[1]);
                assert_eq!(results[0], results[1]);
            }
        }
    }

    #[test]
    fn all_processors_get_the_same() {
        const STRIDE: usize = 67;
        let mut state = 1_u32;
        let mut random = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            [0, HIGHEST as u16, (state >> 16) as u16 & HIGHEST as u16][(state >> 26) as usize % 3]
        };
        let samples: [Vec<u16>; 4] = std::array::from_fn(|_| (0..STRIDE * 64).map(|_| random()).collect());
        for (width, height) in [(4, 4), (4, 16), (8, 4), (8, 8), (16, 8), (32, 64), (64, 64)] {
            // nothing is behind the last sample
            let end = (height - 1) * STRIDE + width;
            let [one, two, three, four] = samples
                .each_ref()
                .map(|samples| (&samples[samples.len() - end..], STRIDE));
            for blocks in [
                [Some(two), None, None],
                [Some(two), Some(three), None],
                [Some(two), Some(three), Some(four)],
                [Some(two), None, Some(four)],
            ] {
                assert_eq!(
                    difference_to_mean(one, blocks, (width, height)),
                    difference_portable(one, blocks, (width, height))
                );
            }
        }
    }

    #[test]
    fn the_largest_contrast_fits() {
        let (dark, bright) = ([0_u16; 4096], [HIGHEST as u16; 4096]);
        let (dark, bright) = ((&dark[..], 64), (&bright[..], 64));
        let highest = HIGHEST as u32;
        assert_eq!(squared_error(dark, bright, (64, 64)), 4096 * highest * highest);
        assert_eq!(
            difference_to_mean(dark, [Some(bright), None, None], (64, 64)),
            4096 * highest
        );
        assert_eq!(transformed_difference(dark, bright, (64, 64)), 256 * 8 * highest);
    }
}
