//! Rounded means of blocks, for samples of every depth.

use super::{Samples, Size};
use crate::encoders::hevc::engine::pixel::Pixel;

/// Writes the mean of two blocks in rows without gaps.
pub fn mean<S: Pixel>(one: Samples<S>, other: Samples<S>, (width, height): Size, output: &mut [S]) {
    by_width!(
        width,
        mean_of::<S: Pixel>(one: Samples<S>, other: Samples<S>, height: usize, output: &mut [S])
    );
}

#[inline(always)]
fn mean_of<S: Pixel, const WIDTH: usize>(one: Samples<S>, other: Samples<S>, height: usize, output: &mut [S]) {
    let row = |(samples, stride): Samples<S>, y: usize| -> [S; WIDTH] {
        *samples[y * stride..].first_chunk().expect("a whole row")
    };
    for (y, output) in output.as_chunks_mut::<WIDTH>().0.iter_mut().take(height).enumerate() {
        let (one, other) = (row(one, y), row(other, y));
        for ((output, one), other) in output.iter_mut().zip(one).zip(other) {
            *output = one.mean(other);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn means_are_rounded_up() {
        let one: Vec<u8> = (0..64 * 9).map(|index| (index * 7 % 256) as u8).collect();
        let other: Vec<u8> = (0..64 * 9).map(|index| (index * 31 % 256) as u8).collect();
        let deep = |samples: &[u8]| samples.iter().map(|&sample| u16::from(sample)).collect::<Vec<_>>();
        for width in [4, 8, 16, 32, 64] {
            let stride = 64;
            let mut means = vec![0; width * 8];
            mean((&one[..], stride), (&other[..], stride), (width, 8), &mut means);
            let mut deep_means = vec![0; width * 8];
            mean(
                (&deep(&one)[..], stride),
                (&deep(&other)[..], stride),
                (width, 8),
                &mut deep_means,
            );
            assert_eq!(deep(&means), deep_means);
            for (index, &mean) in means.iter().enumerate() {
                let at = index / width * stride + index % width;
                assert_eq!(u16::from(mean), (u16::from(one[at]) + u16::from(other[at])).div_ceil(2));
            }
        }
    }
}
