//! Loops over the samples of blocks. Blocks are given from their first sample on, with the distance of their rows; without gaps the distance is the
//! width. Widths are 2, 4, 8, 16 or 32; the errors of a prediction are also there for 64. [`deep`] has the same for samples of more than 8 bits.

/// Calls the function for the width, compiled for AVX2 if the processor has that.
macro_rules! by_width {
    ($width:expr, $function:ident$(::<$sample:ident: $bound:path>)?($($argument:ident: $type:ty),*) $(-> $result:ty)?) => {{
        #[cfg(target_arch = "x86_64")]
        {
            #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
            fn with_avx2<$($sample: $bound,)? const WIDTH: usize>($($argument: $type),*) $(-> $result)? {
                $function::<$($sample,)? WIDTH>($($argument),*)
            }
            if crate::decoders::common::simd::has_avx2() {
                // SAFETY: the processor was just asked for these features.
                return unsafe {
                    match $width {
                        2 => with_avx2::<$($sample,)? 2>($($argument),*),
                        4 => with_avx2::<$($sample,)? 4>($($argument),*),
                        8 => with_avx2::<$($sample,)? 8>($($argument),*),
                        16 => with_avx2::<$($sample,)? 16>($($argument),*),
                        32 => with_avx2::<$($sample,)? 32>($($argument),*),
                        _ => with_avx2::<$($sample,)? 64>($($argument),*),
                    }
                };
            }
        }
        match $width {
            2 => $function::<$($sample,)? 2>($($argument),*),
            4 => $function::<$($sample,)? 4>($($argument),*),
            8 => $function::<$($sample,)? 8>($($argument),*),
            16 => $function::<$($sample,)? 16>($($argument),*),
            32 => $function::<$($sample,)? 32>($($argument),*),
            _ => $function::<$($sample,)? 64>($($argument),*),
        }
    }};
}

#[cfg(target_arch = "x86_64")]
mod avx2;
#[cfg(target_arch = "x86_64")]
mod avx2_deep;
#[cfg(target_arch = "x86_64")]
mod avx2_edges;
pub mod deep;
mod mean;

pub use mean::mean;

use crate::encoders::hevc::engine::sao::{self, EdgeTallies};

pub type Samples<'a, S = u8> = (&'a [S], usize);
/// Width and height
pub type Size = (usize, usize);

/// Returns from the function with the result of the one for AVX2 if the processor has that and the block is not too narrow.
macro_rules! try_avx2 {
    ($width:expr, $function:ident($($argument:expr),*)) => {
        #[cfg(target_arch = "x86_64")]
        if $width >= 4 && crate::decoders::common::simd::has_avx2() {
            // SAFETY: the processor was just asked for these features.
            return unsafe {
                match $width {
                    4 => avx2::$function::<4>($($argument),*),
                    8 => avx2::$function::<8>($($argument),*),
                    16 => avx2::$function::<16>($($argument),*),
                    _ => avx2::$function::<32>($($argument),*),
                }
            };
        }
    };
}

/// Widest block that the loops take at once.
const WIDEST: usize = 32;

/// The part of a block behind its first [`WIDEST`] columns.
fn right_part((samples, stride): Samples) -> Samples {
    (&samples[WIDEST..], stride)
}

fn pairs<'a>(one: Samples<'a>, other: Samples<'a>, (width, height): Size) -> impl Iterator<Item = (u8, u8)> {
    let rows = one.0.chunks(one.1).zip(other.0.chunks(other.1)).take(height);
    rows.flat_map(move |(one, other)| one[..width].iter().copied().zip(other[..width].iter().copied()))
}

pub fn squared_error(one: Samples, other: Samples, size: Size) -> u32 {
    if size.0 > WIDEST {
        let half = (WIDEST, size.1);
        return squared_error(one, other, half) + squared_error(right_part(one), right_part(other), half);
    }
    try_avx2!(size.0, squared_error(one, other, size.1));
    squared_error_portable(one, other, size)
}

fn squared_error_portable(one: Samples, other: Samples, size: Size) -> u32 {
    pairs(one, other, size)
        .map(|(one, other)| u32::from(one.abs_diff(other)).pow(2))
        .sum()
}

/// Of two rows of up to 4096 samples.
pub fn squared_error_of_rows(one: &[u8], other: &[u8]) -> u32 {
    let errors = one
        .iter()
        .zip(other)
        .map(|(&one, &other)| u32::from(one.abs_diff(other)));
    errors.map(|error| error * error).sum()
}

/// Sum of the absolute differences.
#[inline]
pub fn difference(one: Samples, other: Samples, size: Size) -> u32 {
    if size.0 > WIDEST {
        let half = (WIDEST, size.1);
        return difference(one, other, half) + difference(right_part(one), right_part(other), half);
    }
    try_avx2!(size.0, plain_difference(one, other, size.1));
    difference_portable(one, [Some(other), None, None], size)
}

/// Sum of the absolute differences to the rounded mean of the first two blocks, or the one there is, of which the rounded mean with the third one is taken.
pub fn difference_to_mean(source: Samples, blocks: [Option<Samples>; 3], size: Size) -> u32 {
    if size.0 > WIDEST {
        let half = (WIDEST, size.1);
        let right = blocks.map(|block| block.map(right_part));
        return difference_to_mean(source, blocks, half) + difference_to_mean(right_part(source), right, half);
    }
    try_avx2!(size.0, difference(source, blocks, size.1));
    difference_portable(source, blocks, size)
}

fn difference_portable(source: Samples, blocks: [Option<Samples>; 3], (width, height): Size) -> u32 {
    let sample = |(samples, stride): Samples, x: usize, y: usize| u16::from(samples[y * stride + x]);
    let mut sum = 0;
    for y in 0..height {
        for x in 0..width {
            let mut samples = blocks.iter().flatten().map(|&block| sample(block, x, y));
            let first = samples.next().unwrap_or(0);
            let mean = samples.fold(first, |mean, sample| (mean + sample + 1) >> 1);
            sum += u32::from(sample(source, x, y).abs_diff(mean));
        }
    }
    sum
}

/// Half the sum of the absolute values of the Hadamard transforms of the 4x4 blocks of the difference, a better guess of its bits than the sum
/// of differences. Sides are multiples of four.
pub fn transformed_difference(one: Samples, other: Samples, size: Size) -> u32 {
    if size.0 > WIDEST {
        let half = (WIDEST, size.1);
        return transformed_difference(one, other, half)
            + transformed_difference(right_part(one), right_part(other), half);
    }
    try_avx2!(size.0, transformed_difference(one, other, size.1));
    transformed_difference_portable(one, other, size)
}

fn transformed_difference_portable(one: Samples, other: Samples, (width, height): Size) -> u32 {
    let mut sum = 0;
    for y in (0..height).step_by(4) {
        for x in (0..width).step_by(4) {
            let block = |(samples, stride): Samples| -> [u8; 16] {
                std::array::from_fn(|index| samples[(y + index / 4) * stride + x + index % 4])
            };
            sum += crate::encoders::common::kernels::satd4(&block(one), &block(other));
        }
    }
    sum
}

/// `source` less `prediction`, in rows without gaps.
pub fn residual(source: Samples, prediction: Samples, size: Size, output: &mut [i16]) {
    try_avx2!(size.0, residual(source, prediction, size.1, output));
    residual_portable(source, prediction, size, output);
}

fn residual_portable(source: Samples, prediction: Samples, size: Size, output: &mut [i16]) {
    for (output, (source, prediction)) in output.iter_mut().zip(pairs(source, prediction, size)) {
        *output = i16::from(source) - i16::from(prediction);
    }
}

/// Adds a residual to a prediction, all in rows without gaps.
pub fn add(prediction: &[u8], residual: &[i16], output: &mut [u8]) {
    crate::decoders::common::with_avx2!(add_all(prediction: &[u8], residual: &[i16], output: &mut [u8]));
}

#[inline(always)]
fn add_all(prediction: &[u8], residual: &[i16], output: &mut [u8]) {
    for ((output, &prediction), &residual) in output.iter_mut().zip(prediction).zip(residual) {
        *output = i16::from(prediction).saturating_add(residual).clamp(0, 255) as u8;
    }
}

/// Formula 8-309 for flat scaling: `factor` contains the scale of the quantiser.
pub fn scale(levels: &[i16], factor: i32, shift: u32, output: &mut [i16]) {
    #[cfg(target_arch = "x86_64")]
    if crate::decoders::common::simd::has_avx2() {
        // SAFETY: the processor was just asked for these features.
        return unsafe { avx2::scale(levels, factor, shift, output) };
    }
    scale_portable(levels, factor, shift, output);
}

fn scale_portable(levels: &[i16], factor: i32, shift: u32, output: &mut [i16]) {
    let round = 1 << shift >> 1;
    for (output, &level) in output.iter_mut().zip(levels) {
        // the product is close to a coefficient of 16 bits before the shift by at most 8 bits
        let value = (i32::from(level) * factor + round) >> shift;
        *output = value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
    }
}

/// Described in [`sao::add_edges`].
pub fn add_edges(source: &[u8], around: [&[u8]; 3], tallies: &mut EdgeTallies) {
    #[cfg(target_arch = "x86_64")]
    if crate::decoders::common::simd::has_avx2() {
        // SAFETY: the processor was just asked for these features.
        return unsafe { avx2_edges::add_edges(source, around, tallies) };
    }
    sao::add_edges(source, around, tallies);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn differences_of_flat_blocks() {
        let (one, other) = ([90_u8; 256], [100_u8; 256]);
        let (one, other) = ((&one[..], 16), (&other[..], 16));
        assert_eq!(difference(one, other, (16, 16)), 2560);
        assert_eq!(squared_error(one, other, (16, 16)), 25600);
        // only the first coefficient of every 4x4 block is left
        assert_eq!(transformed_difference(one, other, (16, 8)), 8 * 80);
        assert_eq!(
            difference_to_mean(one, [Some(one), Some(other), None], (16, 16)),
            5 * 256
        );
        assert_eq!(
            difference_to_mean(one, [Some(one), Some(other), Some(one)], (16, 16)),
            3 * 256
        );
    }

    #[test]
    fn all_processors_get_the_same() {
        const STRIDE: usize = 37;
        let mut state = 1_u32;
        let mut random = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            // often the ends of the range
            [0, 255, (state >> 16) as u8][(state >> 26) as usize % 3]
        };
        let samples: [Vec<u8>; 4] = std::array::from_fn(|_| (0..STRIDE * 32).map(|_| random()).collect());
        for width in [2, 4, 8, 16, 32] {
            for height in [4, 8, 16, 32] {
                // nothing is behind the last sample
                let end = (height - 1) * STRIDE + width;
                let [one, two, three, four] = samples
                    .each_ref()
                    .map(|samples| (&samples[samples.len() - end..], STRIDE));
                let size = (width, height);
                assert_eq!(squared_error(one, two, size), squared_error_portable(one, two, size));
                if width >= 4 {
                    let expected = transformed_difference_portable(one, two, size);
                    assert_eq!(transformed_difference(one, two, size), expected);
                }
                let expected = difference_portable(one, [Some(two), None, None], size);
                assert_eq!(difference(one, two, size), expected);
                for blocks in [
                    [Some(two), None, None],
                    [Some(two), Some(three), None],
                    [Some(two), Some(three), Some(four)],
                    [Some(two), None, Some(four)],
                ] {
                    assert_eq!(
                        difference_to_mean(one, blocks, size),
                        difference_portable(one, blocks, size)
                    );
                }
                let mut results = [vec![0; width * height], vec![0; width * height]];
                residual(one, two, size, &mut results[0]);
                residual_portable(one, two, size, &mut results[1]);
                assert_eq!(results[0], results[1]);
                if width == height && width >= 4 {
                    let levels = results[1].clone();
                    scale(&levels, 5120, 7, &mut results[0]);
                    scale_portable(&levels, 5120, 7, &mut results[1]);
                    assert_eq!(results[0], results[1]);
                }
            }
        }
    }
}
