//! Filters between the samples of a picture, VP9 bitstream specification, section 8.5.2.3.

#![expect(
    clippy::inline_always,
    reason = "the steps only become vector instructions when they end up in one loop"
)]

use super::picture::{LANES, Sample, TAPS};

/// Rows of samples to read, `stride` apart.
#[derive(Clone, Copy)]
pub(super) struct Rows<'a, S> {
    pub(super) samples: &'a [S],
    pub(super) stride: usize,
}

pub(super) struct RowsMut<'a, S> {
    pub(super) samples: &'a mut [S],
    pub(super) stride: usize,
    /// A multiple of `LANES` for the filters.
    pub(super) width: usize,
    pub(super) height: usize,
}

impl<S: Copy> RowsMut<'_, S> {
    /// Pairs of a row to read and one to write, which has the width of a block.
    #[inline(always)]
    pub(super) fn with<'a>(&'a mut self, from: Rows<'a, S>) -> impl Iterator<Item = (&'a [S], &'a mut [S])> {
        let width = self.width;
        from.samples
            .chunks(from.stride)
            .zip(self.samples.chunks_mut(self.stride))
            .take(self.height)
            .map(move |(from, to)| (&from[..width], &mut to[..width]))
    }
}

#[inline(always)]
pub(super) fn filter<S: Sample>(from: Rows<'_, S>, step: usize, taps: &[i16; TAPS], max: i32, to: &mut RowsMut<'_, S>) {
    let width = to.width;
    for (row, to) in to.samples.chunks_mut(to.stride).take(to.height).enumerate() {
        let from = &from.samples[row * from.stride..];
        // spelled out, because `map` of an array is not always inlined and costs up to a tenth of the whole decoder then
        let lanes = |tap: usize| from[tap * step..][..width].as_chunks::<LANES>().0;
        let [s0, s1, s2, s3] = [lanes(0), lanes(1), lanes(2), lanes(3)];
        let [s4, s5, s6, s7] = [lanes(4), lanes(5), lanes(6), lanes(7)];
        for (index, to) in to[..width].as_chunks_mut::<LANES>().0.iter_mut().enumerate() {
            let sources = [
                &s0[index], &s1[index], &s2[index], &s3[index], &s4[index], &s5[index], &s6[index], &s7[index],
            ];
            *to = S::filtered(sources, taps, max);
        }
    }
}

#[inline(always)]
pub(super) fn add_mean<S: Sample>(from: Rows<'_, S>, to: &mut RowsMut<'_, S>) {
    for (from, to) in to.with(from) {
        for (to, &from) in to.iter_mut().zip(from) {
            *to = to.mean(from);
        }
    }
}

/// Up to 32 samples of 8 bits or 16 of up to 12 bits at once.
#[cfg(target_arch = "x86_64")]
pub(super) mod avx2 {
    use std::arch::x86_64::{
        __m128i, __m256i, _mm_add_epi16, _mm_loadl_epi64, _mm_loadu_si128, _mm_maddubs_epi16, _mm_packus_epi16,
        _mm_set1_epi16, _mm_srai_epi16, _mm_storel_epi64, _mm_storeu_si128, _mm_unpackhi_epi8, _mm_unpacklo_epi8,
        _mm256_add_epi16, _mm256_add_epi32, _mm256_castsi128_si256, _mm256_castsi256_si128, _mm256_loadu_si256,
        _mm256_madd_epi16, _mm256_maddubs_epi16, _mm256_min_epu16, _mm256_packus_epi16, _mm256_packus_epi32,
        _mm256_set1_epi16, _mm256_set1_epi32, _mm256_srai_epi16, _mm256_srai_epi32, _mm256_storeu_si256,
        _mm256_unpackhi_epi8, _mm256_unpackhi_epi16, _mm256_unpacklo_epi8, _mm256_unpacklo_epi16,
    };

    use super::{
        super::picture::{FILTER_BITS, FILTER_HALF, TAPS},
        Rows, RowsMut,
    };

    const SHIFT: i32 = FILTER_BITS as i32;
    /// What all results are lower by until the end, so that the sums fit into 16 bits with the sign. Steps on the way
    /// may wrap around.
    const MIDDLE: i16 = 128;
    const OFFSET: i16 = (1 << (SHIFT - 1)) - (MIDDLE << SHIFT);

    /// Two neighbouring taps for each pair of samples.
    #[inline]
    fn pairs(taps: &[i16; TAPS]) -> [i16; TAPS / 2] {
        std::array::from_fn(|pair| i16::from_le_bytes([taps[2 * pair] as u8, taps[2 * pair + 1] as u8]))
    }

    macro_rules! weigh {
        ($name:ident, $vector:ty, $low:ident, $high:ident, $multiply:ident, $add:ident, $shift:ident, $splat:ident,
            $narrow:ident) => {
            /// The filtered samples from those at each tap.
            #[inline]
            #[target_feature(enable = "avx2")]
            fn $name(lines: [$vector; TAPS], pairs: [i16; TAPS / 2]) -> $vector {
                let mut sums = [$splat(OFFSET); 2];
                for (index, pair) in pairs.into_iter().enumerate() {
                    let (first, second, pair) = (lines[2 * index], lines[2 * index + 1], $splat(pair));
                    sums[0] = $add(sums[0], $multiply($low(first, second), pair));
                    sums[1] = $add(sums[1], $multiply($high(first, second), pair));
                }
                let middle = $splat(MIDDLE);
                $narrow(
                    $add($shift::<SHIFT>(sums[0]), middle),
                    $add($shift::<SHIFT>(sums[1]), middle),
                )
            }
        };
    }
    weigh!(
        weigh_32,
        __m256i,
        _mm256_unpacklo_epi8,
        _mm256_unpackhi_epi8,
        _mm256_maddubs_epi16,
        _mm256_add_epi16,
        _mm256_srai_epi16,
        _mm256_set1_epi16,
        _mm256_packus_epi16
    );
    weigh!(
        weigh_16,
        __m128i,
        _mm_unpacklo_epi8,
        _mm_unpackhi_epi8,
        _mm_maddubs_epi16,
        _mm_add_epi16,
        _mm_srai_epi16,
        _mm_set1_epi16,
        _mm_packus_epi16
    );

    /// Taps have to be below 128, which only the one that copies a sample is not.
    #[target_feature(enable = "avx2")]
    pub(in super::super) fn filter(from: Rows<'_, u8>, step: usize, taps: &[i16; TAPS], to: &mut RowsMut<'_, u8>) {
        let pairs = pairs(taps);
        let width = to.width;
        for (row, to) in to.samples.chunks_mut(to.stride).take(to.height).enumerate() {
            let from = &from.samples[row * from.stride..][..(TAPS - 1) * step + width];
            let to = &mut to[..width];
            macro_rules! filter {
                ($width:literal, $x:expr, $load:ident, $weigh:ident, $store:ident) => {
                    assert!($x + $width <= width);
                    let lines = [0, 1, 2, 3, 4, 5, 6, 7].map(|tap| {
                        // SAFETY: `from` has `width` samples from `tap * step` on, and `x + $width` is not above it.
                        unsafe { $load(from.as_ptr().add(tap * step + $x).cast()) }
                    });
                    let result = $weigh(lines, pairs);
                    // SAFETY: `to` has `width` samples.
                    unsafe { $store(to.as_mut_ptr().add($x).cast(), result) };
                };
            }
            let mut x = 0;
            while x + 32 <= width {
                filter!(32, x, _mm256_loadu_si256, weigh_32, _mm256_storeu_si256);
                x += 32;
            }
            if x + 16 <= width {
                filter!(16, x, _mm_loadu_si128, weigh_16, _mm_storeu_si128);
                x += 16;
            }
            if x < width {
                filter!(8, x, _mm_loadl_epi64, weigh_16, _mm_storel_epi64);
            }
        }
    }

    /// The filtered samples from those at each tap, which have less than 16 bits.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn weigh_wide(lines: [__m256i; TAPS], pairs: [__m256i; TAPS / 2], max: __m256i) -> __m256i {
        let mut sums = [_mm256_set1_epi32(FILTER_HALF); 2];
        for (index, pair) in pairs.into_iter().enumerate() {
            let (first, second) = (lines[2 * index], lines[2 * index + 1]);
            sums[0] = _mm256_add_epi32(sums[0], _mm256_madd_epi16(_mm256_unpacklo_epi16(first, second), pair));
            sums[1] = _mm256_add_epi32(sums[1], _mm256_madd_epi16(_mm256_unpackhi_epi16(first, second), pair));
        }
        let [low, high] = sums;
        let narrowed = _mm256_packus_epi32(_mm256_srai_epi32::<SHIFT>(low), _mm256_srai_epi32::<SHIFT>(high));
        _mm256_min_epu16(narrowed, max)
    }

    /// The same for samples of up to 12 bits, of which `max` is the largest.
    #[target_feature(enable = "avx2")]
    pub(in super::super) fn filter_wide(
        from: Rows<'_, u16>,
        step: usize,
        taps: &[i16; TAPS],
        max: i32,
        to: &mut RowsMut<'_, u16>,
    ) {
        let pairs = [0, 2, 4, 6].map(|tap| {
            let [first, second] = [taps[tap], taps[tap + 1]].map(i32::from);
            _mm256_set1_epi32(second << 16 | first & 0xFFFF)
        });
        let max = _mm256_set1_epi16(max as i16);
        let width = to.width;
        for (row, to) in to.samples.chunks_mut(to.stride).take(to.height).enumerate() {
            let from = &from.samples[row * from.stride..][..(TAPS - 1) * step + width];
            let to = &mut to[..width];
            let mut x = 0;
            while x + 16 <= width {
                let lines = [0, 1, 2, 3, 4, 5, 6, 7].map(|tap| {
                    // SAFETY: `from` has `width` samples from `tap * step` on, and `x + 16` is not above it.
                    unsafe { _mm256_loadu_si256(from.as_ptr().add(tap * step + x).cast()) }
                });
                let result = weigh_wide(lines, pairs, max);
                // SAFETY: `to` has `width` samples.
                unsafe { _mm256_storeu_si256(to.as_mut_ptr().add(x).cast(), result) };
                x += 16;
            }
            if x < width {
                assert!(x + 8 <= width);
                let lines = [0, 1, 2, 3, 4, 5, 6, 7].map(|tap| {
                    // SAFETY: as above with half as many samples.
                    _mm256_castsi128_si256(unsafe { _mm_loadu_si128(from.as_ptr().add(tap * step + x).cast()) })
                });
                let result = _mm256_castsi256_si128(weigh_wide(lines, pairs, max));
                // SAFETY: `to` has `width` samples.
                unsafe { _mm_storeu_si128(to.as_mut_ptr().add(x).cast(), result) };
            }
        }
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::*;
    use crate::decoders::{common::simd::has_avx2, vp9::tables::SUBPEL_FILTERS};

    #[test]
    fn avx2_gives_the_same() {
        if !has_avx2() {
            return;
        }
        const STRIDE: usize = 80;
        let mut state = 1_u32;
        let mut random = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            state >> 16
        };
        // the extremes give the largest sums
        let samples: Vec<u8> = (0..STRIDE * 60)
            .map(|index| {
                let sample = random() as u8;
                if index / STRIDE % 20 < 12 {
                    if sample < 128 { 0 } else { 255 }
                } else {
                    sample
                }
            })
            .collect();
        let from = Rows {
            samples: &samples,
            stride: STRIDE,
        };
        for taps in SUBPEL_FILTERS.iter().flat_map(|filters| &filters[1..]) {
            for (step, width) in [(1, 8), (1, 24), (STRIDE, 56), (STRIDE, 64), (1, 64)] {
                let results = [false, true].map(|is_fast| {
                    let mut result = vec![0; STRIDE * 50];
                    let mut to = RowsMut {
                        samples: &mut result,
                        stride: STRIDE,
                        width,
                        height: 50,
                    };
                    if is_fast {
                        // SAFETY: the processor was just asked for this feature.
                        unsafe { avx2::filter(from, step, taps, &mut to) };
                    } else {
                        filter(from, step, taps, 255, &mut to);
                    }
                    result
                });
                assert_eq!(results[0], results[1], "{taps:?} {step} {width}");
            }
        }
    }

    #[test]
    fn avx2_gives_the_same_for_12_bits() {
        if !has_avx2() {
            return;
        }
        const STRIDE: usize = 80;
        const MAX: u16 = 0xFFF;
        let mut state = 1_u32;
        let samples: Vec<u16> = (0..STRIDE * 60)
            .map(|index| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
                let sample = (state >> 16) as u16 & MAX;
                if index / STRIDE % 20 < 12 {
                    if sample <= MAX / 2 { 0 } else { MAX }
                } else {
                    sample
                }
            })
            .collect();
        let from = Rows {
            samples: &samples,
            stride: STRIDE,
        };
        for taps in SUBPEL_FILTERS.as_flattened() {
            for (step, width) in [(1, 8), (1, 24), (STRIDE, 56), (STRIDE, 64), (1, 64)] {
                let results = [false, true].map(|is_fast| {
                    let mut result = vec![0; STRIDE * 50];
                    let mut to = RowsMut {
                        samples: &mut result,
                        stride: STRIDE,
                        width,
                        height: 50,
                    };
                    if is_fast {
                        // SAFETY: the processor was just asked for this feature.
                        unsafe { avx2::filter_wide(from, step, taps, MAX.into(), &mut to) };
                    } else {
                        filter(from, step, taps, MAX.into(), &mut to);
                    }
                    result
                });
                assert_eq!(results[0], results[1], "{taps:?} {step} {width}");
            }
        }
    }
}
