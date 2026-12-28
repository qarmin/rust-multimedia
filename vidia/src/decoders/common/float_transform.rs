//! Inverse discrete cosine transform of 8x8 blocks for codecs with more than 8 bits, whose integer transforms would need
//! 64 bits. Only additions and multiplications, so the result is the same on every machine.

#![expect(
    clippy::indexing_slicing,
    reason = "all indices are constants or run over arrays of eight"
)]

/// Coefficients in rows of rising horizontal frequency, or samples.
pub type Block = [[f32; 8]; 8];

/// Half the cosine of k pi / 16 for k from 1 to 7.
const C1: f32 = 0.490_392_64;
const C2: f32 = 0.461_939_77;
const C3: f32 = 0.415_734_8;
const C4: f32 = 0.353_553_4;
const C5: f32 = 0.277_785_12;
const C6: f32 = 0.191_341_71;
const C7: f32 = 0.097_545_16;

/// How the results of the transform, which lie around zero, become samples.
#[derive(Clone, Copy, Debug)]
pub struct Range {
    pub scale: f32,
    /// Added after the scale, with the half for rounding.
    pub middle: f32,
    pub largest: f32,
}

impl Range {
    #[inline]
    pub fn new(bits: u32, scale: f32) -> Self {
        Self {
            scale,
            middle: (1 << (bits - 1)) as f32 + 0.5,
            largest: ((1 << bits) - 1) as f32,
        }
    }

    #[inline]
    fn sample(&self, value: f32) -> u16 {
        (value * self.scale + self.middle).clamp(0.0, self.largest) as u16
    }
}

/// Turns coefficients into rows of samples.
#[inline]
pub fn samples(coefficients: &Block, range: Range) -> [[u16; 8]; 8] {
    #[cfg(target_arch = "x86_64")]
    if crate::decoders::common::simd::has_avx2() {
        // SAFETY: the processor was just asked for AVX2.
        return unsafe { avx2::samples(coefficients, range) };
    }
    inverse(coefficients).map(|row| row.map(|value| range.sample(value)))
}

/// Like [`samples`] for a block with only the first coefficient, which makes all samples the same.
#[inline]
pub fn flat_sample(coefficient: f32, range: Range) -> u16 {
    range.sample(coefficient * C4 * C4)
}

fn combine(rows: [&[f32; 8]; 4], factors: [f32; 4]) -> [f32; 8] {
    std::array::from_fn(|lane| {
        let first = rows[0][lane] * factors[0] + rows[1][lane] * factors[1];
        first + (rows[2][lane] * factors[2] + rows[3][lane] * factors[3])
    })
}

/// Transforms the eight columns at once.
fn pass(rows: &Block) -> Block {
    let [x0, x1, x2, x3, x4, x5, x6, x7] = rows;
    let (even, odd) = ([x0, x4, x2, x6], [x1, x3, x5, x7]);
    let even = [
        combine(even, [C4, C4, C2, C6]),
        combine(even, [C4, -C4, C6, -C2]),
        combine(even, [C4, -C4, -C6, C2]),
        combine(even, [C4, C4, -C2, -C6]),
    ];
    let odd = [
        combine(odd, [C1, C3, C5, C7]),
        combine(odd, [C3, -C7, -C1, -C5]),
        combine(odd, [C5, -C1, C7, C3]),
        combine(odd, [C7, -C5, C3, -C1]),
    ];
    std::array::from_fn(|row| {
        let index = row.min(7 - row);
        let sign = if row < 4 { 1.0 } else { -1.0 };
        std::array::from_fn(|lane| even[index][lane] + sign * odd[index][lane])
    })
}

fn transpose(rows: &Block) -> Block {
    std::array::from_fn(|row| std::array::from_fn(|column| rows[column][row]))
}

fn inverse(coefficients: &Block) -> Block {
    transpose(&pass(&transpose(&pass(coefficients))))
}

/// The same operations in the same order, so that the results are the very same.
#[cfg(target_arch = "x86_64")]
mod avx2 {
    use std::arch::x86_64::{
        __m256, __m256i, _mm256_add_ps, _mm256_cvttps_epi32, _mm256_max_ps, _mm256_min_ps, _mm256_mul_ps,
        _mm256_packus_epi32, _mm256_permute2f128_ps, _mm256_permute4x64_epi64, _mm256_set1_ps, _mm256_setzero_ps,
        _mm256_shuffle_ps, _mm256_sub_ps, _mm256_unpackhi_ps, _mm256_unpacklo_ps,
    };

    use super::{Block, C1, C2, C3, C4, C5, C6, C7, Range};

    #[inline]
    #[target_feature(enable = "avx2")]
    fn pass(rows: [__m256; 8]) -> [__m256; 8] {
        let times = |row: __m256, factor: f32| _mm256_mul_ps(row, _mm256_set1_ps(factor));
        let [x0, x1, x2, x3, x4, x5, x6, x7] = rows;
        let (first, fourth) = (times(x0, C4), times(x4, C4));
        let (sum, difference) = (_mm256_add_ps(first, fourth), _mm256_sub_ps(first, fourth));
        let outer = _mm256_add_ps(times(x2, C2), times(x6, C6));
        let inner = _mm256_sub_ps(times(x2, C6), times(x6, C2));
        let even = [
            _mm256_add_ps(sum, outer),
            _mm256_add_ps(difference, inner),
            _mm256_sub_ps(difference, inner),
            _mm256_sub_ps(sum, outer),
        ];
        let odd = [
            _mm256_add_ps(
                _mm256_add_ps(times(x1, C1), times(x3, C3)),
                _mm256_add_ps(times(x5, C5), times(x7, C7)),
            ),
            _mm256_sub_ps(
                _mm256_sub_ps(times(x1, C3), times(x3, C7)),
                _mm256_add_ps(times(x5, C1), times(x7, C5)),
            ),
            _mm256_add_ps(
                _mm256_sub_ps(times(x1, C5), times(x3, C1)),
                _mm256_add_ps(times(x5, C7), times(x7, C3)),
            ),
            _mm256_add_ps(
                _mm256_sub_ps(times(x1, C7), times(x3, C5)),
                _mm256_sub_ps(times(x5, C3), times(x7, C1)),
            ),
        ];
        [
            _mm256_add_ps(even[0], odd[0]),
            _mm256_add_ps(even[1], odd[1]),
            _mm256_add_ps(even[2], odd[2]),
            _mm256_add_ps(even[3], odd[3]),
            _mm256_sub_ps(even[3], odd[3]),
            _mm256_sub_ps(even[2], odd[2]),
            _mm256_sub_ps(even[1], odd[1]),
            _mm256_sub_ps(even[0], odd[0]),
        ]
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    fn transpose(rows: [__m256; 8]) -> [__m256; 8] {
        /// Transposes the 4x4 parts of four rows in both halves.
        #[inline]
        #[target_feature(enable = "avx2")]
        fn quarters(a: __m256, b: __m256, c: __m256, d: __m256) -> [__m256; 4] {
            let (ab, cd) = (_mm256_unpacklo_ps(a, b), _mm256_unpacklo_ps(c, d));
            let (ab_high, cd_high) = (_mm256_unpackhi_ps(a, b), _mm256_unpackhi_ps(c, d));
            [
                _mm256_shuffle_ps::<0x44>(ab, cd),
                _mm256_shuffle_ps::<0xEE>(ab, cd),
                _mm256_shuffle_ps::<0x44>(ab_high, cd_high),
                _mm256_shuffle_ps::<0xEE>(ab_high, cd_high),
            ]
        }
        let [a0, a1, a2, a3] = quarters(rows[0], rows[1], rows[2], rows[3]);
        let [b0, b1, b2, b3] = quarters(rows[4], rows[5], rows[6], rows[7]);
        [
            _mm256_permute2f128_ps::<0x20>(a0, b0),
            _mm256_permute2f128_ps::<0x20>(a1, b1),
            _mm256_permute2f128_ps::<0x20>(a2, b2),
            _mm256_permute2f128_ps::<0x20>(a3, b3),
            _mm256_permute2f128_ps::<0x31>(a0, b0),
            _mm256_permute2f128_ps::<0x31>(a1, b1),
            _mm256_permute2f128_ps::<0x31>(a2, b2),
            _mm256_permute2f128_ps::<0x31>(a3, b3),
        ]
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    pub(super) fn samples(coefficients: &Block, range: Range) -> [[u16; 8]; 8] {
        // SAFETY: both types are 256 bytes of plain numbers.
        let rows: [__m256; 8] = unsafe { std::mem::transmute(*coefficients) };
        let rows = transpose(pass(transpose(pass(rows))));
        let (scale, middle) = (_mm256_set1_ps(range.scale), _mm256_set1_ps(range.middle));
        let largest = _mm256_set1_ps(range.largest);
        let convert = |row: __m256| {
            let value = _mm256_add_ps(_mm256_mul_ps(row, scale), middle);
            _mm256_cvttps_epi32(_mm256_min_ps(_mm256_max_ps(value, _mm256_setzero_ps()), largest))
        };
        let pair = |first: __m256, second: __m256| {
            _mm256_permute4x64_epi64::<0xD8>(_mm256_packus_epi32(convert(first), convert(second)))
        };
        let pairs = [
            pair(rows[0], rows[1]),
            pair(rows[2], rows[3]),
            pair(rows[4], rows[5]),
            pair(rows[6], rows[7]),
        ];
        // SAFETY: both types are 128 bytes of plain numbers.
        unsafe { std::mem::transmute::<[__m256i; 4], [[u16; 8]; 8]>(pairs) }
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::PI;

    use super::*;

    fn coefficients(seed: usize) -> Block {
        std::array::from_fn(|v| std::array::from_fn(|u| ((u * 37 + v * 101 + u * v * seed) % 201) as f32 - 100.0))
    }

    #[test]
    fn agrees_with_the_definition() {
        let coefficients = coefficients(0);
        let result = inverse(&coefficients);
        for (y, row) in result.iter().enumerate() {
            for (x, &value) in row.iter().enumerate() {
                let mut sum = 0.0;
                for (v, row) in coefficients.iter().enumerate() {
                    for (u, &coefficient) in row.iter().enumerate() {
                        let scale = |k: usize| if k == 0 { 0.5_f64.sqrt() } else { 1.0 };
                        let wave = |k: usize, at: usize| scale(k) * ((2 * at + 1) as f64 * k as f64 * PI / 16.0).cos();
                        sum += f64::from(coefficient) * wave(u, x) * wave(v, y) / 4.0;
                    }
                }
                assert!((f64::from(value) - sum).abs() < 0.001, "{value} instead of {sum}");
            }
        }
    }

    #[test]
    fn samples_are_the_same_with_and_without_vectors() {
        // so large a scale shows differences in the last bits
        for range in [Range::new(10, 1.0), Range::new(12, 8.0), Range::new(16, 97.0)] {
            for seed in 0..100 {
                let coefficients = coefficients(seed);
                let expected = inverse(&coefficients).map(|row| row.map(|value| range.sample(value)));
                assert_eq!(samples(&coefficients, range), expected);
            }
        }
    }

    #[test]
    fn flat_blocks_are_the_same() {
        let range = Range::new(12, 8.0);
        for first in [-2047.0, -3.7, 0.0, 1.0, 1234.5] {
            let mut coefficients = [[0.0; 8]; 8];
            coefficients[0][0] = first;
            assert_eq!(samples(&coefficients, range), [[flat_sample(first, range); 8]; 8]);
        }
    }
}
