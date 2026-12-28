//! Loops over blocks for processors with AVX2. Widths are 4, 8, 16 or 32, heights multiples of four.

use std::arch::x86_64::{
    __m128i, __m256i, _mm_add_epi64, _mm_cvtsi32_si128, _mm_cvtsi64_si128, _mm_cvtsi128_si32, _mm_loadu_si128,
    _mm_shuffle_epi32, _mm_unpacklo_epi32, _mm_unpacklo_epi64, _mm256_abs_epi16, _mm256_add_epi16, _mm256_add_epi32,
    _mm256_add_epi64, _mm256_avg_epu8, _mm256_castsi128_si256, _mm256_castsi256_si128, _mm256_cvtepi16_epi32,
    _mm256_cvtepu8_epi16, _mm256_extracti128_si256, _mm256_inserti128_si256, _mm256_loadu_si256, _mm256_madd_epi16,
    _mm256_max_epi16, _mm256_mullo_epi32, _mm256_packs_epi32, _mm256_permute4x64_epi64, _mm256_sad_epu8,
    _mm256_set1_epi16, _mm256_set1_epi32, _mm256_setzero_si256, _mm256_shuffle_epi32, _mm256_sra_epi32,
    _mm256_sub_epi16, _mm256_unpackhi_epi8, _mm256_unpackhi_epi16, _mm256_unpackhi_epi32, _mm256_unpacklo_epi8,
    _mm256_unpacklo_epi16, _mm256_unpacklo_epi32,
};

use super::Samples;
use crate::decoders::common::simd::avx2::{load_16, store_16};

/// A block whose samples were checked to be there.
#[derive(Clone, Copy)]
struct Rows<const WIDTH: usize> {
    first: *const u8,
    stride: usize,
    height: usize,
}

impl<const WIDTH: usize> Rows<WIDTH> {
    #[inline]
    fn new((samples, stride): Samples, height: usize) -> Self {
        assert!(height > 0 && samples.len() >= (height - 1) * stride + WIDTH);
        Self {
            first: samples.as_ptr(),
            stride,
            height,
        }
    }

    /// 32 samples, which are the next `32 / WIDTH` rows, or four of 4 samples.
    #[target_feature(enable = "avx2")]
    #[inline]
    fn some(&self, row: usize) -> __m256i {
        debug_assert!(row + step::<WIDTH>() <= self.height);
        // SAFETY: callers go through the rows in steps, so all these rows are in the block, whose samples are known to be there.
        unsafe {
            let at = |down: usize| self.first.add((row + down) * self.stride);
            match WIDTH {
                4 => _mm256_castsi128_si256(self.four(row)),
                8 => {
                    let half = |down| {
                        let load = |down| _mm_cvtsi64_si128(at(down).cast::<i64>().read_unaligned());
                        _mm_unpacklo_epi64(load(down), load(down + 1))
                    };
                    _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(half(0)), half(2))
                }
                16 => {
                    let load = |down| _mm_loadu_si128(at(down).cast());
                    _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(load(0)), load(1))
                }
                _ => _mm256_loadu_si256(at(0).cast()),
            }
        }
    }

    /// Four rows of four samples.
    #[target_feature(enable = "avx2")]
    #[inline]
    fn four(&self, row: usize) -> __m128i {
        let load = |down: usize| {
            // SAFETY: as in `some`.
            _mm_cvtsi32_si128(unsafe {
                self.first
                    .add((row + down) * self.stride)
                    .cast::<i32>()
                    .read_unaligned()
            })
        };
        _mm_unpacklo_epi64(
            _mm_unpacklo_epi32(load(0), load(1)),
            _mm_unpacklo_epi32(load(2), load(3)),
        )
    }

    /// 16 samples of a row as words; for narrower blocks those of the row in the lower half and those of the row four below in the upper
    /// one, if there is one.
    #[target_feature(enable = "avx2")]
    #[inline]
    fn words(&self, row: usize, column: usize) -> __m256i {
        debug_assert!(row < self.height && column < WIDTH);
        let zero = _mm_cvtsi32_si128(0);
        // SAFETY: the rows are those of the block, and columns are taken in steps of 16 in wider blocks.
        let bytes = unsafe {
            let at = |row: usize| self.first.add(row * self.stride + column);
            let has_other = row + 4 < self.height;
            match WIDTH {
                4 => {
                    let load = |row| _mm_cvtsi32_si128(at(row).cast::<i32>().read_unaligned());
                    _mm_unpacklo_epi64(load(row), if has_other { load(row + 4) } else { zero })
                }
                8 => {
                    let load = |row| _mm_cvtsi64_si128(at(row).cast::<i64>().read_unaligned());
                    _mm_unpacklo_epi64(load(row), if has_other { load(row + 4) } else { zero })
                }
                _ => _mm_loadu_si128(at(row).cast()),
            }
        };
        _mm256_cvtepu8_epi16(bytes)
    }
}

/// Rows in one vector.
const fn step<const WIDTH: usize>() -> usize {
    match WIDTH {
        4 | 8 => 4,
        16 => 2,
        _ => 1,
    }
}

#[target_feature(enable = "avx2")]
#[inline]
fn total_of_quarters(sums: __m256i) -> u32 {
    let half = _mm_add_epi64(_mm256_castsi256_si128(sums), _mm256_extracti128_si256::<1>(sums));
    (_mm_cvtsi128_si32(half) + _mm_cvtsi128_si32(_mm_shuffle_epi32::<0b10>(half))) as u32
}

#[target_feature(enable = "avx2")]
#[inline]
fn total_of_eighths(sums: __m256i) -> u32 {
    let zero = _mm256_setzero_si256();
    total_of_quarters(_mm256_add_epi64(
        _mm256_unpacklo_epi32(sums, zero),
        _mm256_unpackhi_epi32(sums, zero),
    ))
}

#[target_feature(enable = "avx2")]
pub fn plain_difference<const WIDTH: usize>(one: Samples, other: Samples, height: usize) -> u32 {
    let (one, other) = (Rows::<WIDTH>::new(one, height), Rows::<WIDTH>::new(other, height));
    let mut sums = _mm256_setzero_si256();
    for row in (0..height).step_by(step::<WIDTH>()) {
        sums = _mm256_add_epi64(sums, _mm256_sad_epu8(one.some(row), other.some(row)));
    }
    total_of_quarters(sums)
}

/// Difference of `source` to the block itself, or to its mean with the second one, which is then averaged with the third one.
#[target_feature(enable = "avx2")]
pub fn difference<const WIDTH: usize>(source: Samples, blocks: [Option<Samples>; 3], height: usize) -> u32 {
    let source = Rows::<WIDTH>::new(source, height);
    let [Some(first), second, third] = blocks else { return 0 };
    let first = Rows::<WIDTH>::new(first, height);
    let mut sums = _mm256_setzero_si256();
    match (second, third) {
        (None, None) => {
            for row in (0..height).step_by(step::<WIDTH>()) {
                sums = _mm256_add_epi64(sums, _mm256_sad_epu8(source.some(row), first.some(row)));
            }
        }
        (Some(second), None) | (None, Some(second)) => {
            let second = Rows::<WIDTH>::new(second, height);
            for row in (0..height).step_by(step::<WIDTH>()) {
                let mean = _mm256_avg_epu8(first.some(row), second.some(row));
                sums = _mm256_add_epi64(sums, _mm256_sad_epu8(source.some(row), mean));
            }
        }
        (Some(second), Some(third)) => {
            let (second, third) = (Rows::<WIDTH>::new(second, height), Rows::<WIDTH>::new(third, height));
            for row in (0..height).step_by(step::<WIDTH>()) {
                let mean = _mm256_avg_epu8(first.some(row), second.some(row));
                let mean = _mm256_avg_epu8(mean, third.some(row));
                sums = _mm256_add_epi64(sums, _mm256_sad_epu8(source.some(row), mean));
            }
        }
    }
    total_of_quarters(sums)
}

#[target_feature(enable = "avx2")]
pub fn squared_error<const WIDTH: usize>(one: Samples, other: Samples, height: usize) -> u32 {
    let (one, other) = (Rows::<WIDTH>::new(one, height), Rows::<WIDTH>::new(other, height));
    let zero = _mm256_setzero_si256();
    let mut sums = zero;
    for row in (0..height).step_by(step::<WIDTH>()) {
        let (one, other) = (one.some(row), other.some(row));
        let lower = _mm256_sub_epi16(_mm256_unpacklo_epi8(one, zero), _mm256_unpacklo_epi8(other, zero));
        let upper = _mm256_sub_epi16(_mm256_unpackhi_epi8(one, zero), _mm256_unpackhi_epi8(other, zero));
        sums = _mm256_add_epi32(sums, _mm256_madd_epi16(lower, lower));
        sums = _mm256_add_epi32(sums, _mm256_madd_epi16(upper, upper));
    }
    total_of_eighths(sums)
}

/// Sums and differences of the first with the last and of both in the middle, and those of their results.
#[target_feature(enable = "avx2")]
#[inline]
fn hadamard(rows: [__m256i; 4]) -> [__m256i; 4] {
    let [a, b, c, d] = rows;
    let (outer, inner) = (_mm256_add_epi16(a, d), _mm256_add_epi16(b, c));
    let (outer_change, inner_change) = (_mm256_sub_epi16(a, d), _mm256_sub_epi16(b, c));
    [
        _mm256_add_epi16(outer, inner),
        _mm256_sub_epi16(outer, inner),
        _mm256_add_epi16(outer_change, inner_change),
        _mm256_sub_epi16(outer_change, inner_change),
    ]
}

/// Sums of the absolute values of the transforms of four blocks of 4x4 whose rows are next to each other.
#[target_feature(enable = "avx2")]
#[inline]
fn transformed_sums(rows: [__m256i; 4]) -> __m256i {
    let [a, b, c, d] = hadamard(rows);
    // two columns in each quarter of a pair of vectors: the first ones, then those behind them
    let (upper_left, upper_right) = (_mm256_unpacklo_epi16(a, b), _mm256_unpackhi_epi16(a, b));
    let (lower_left, lower_right) = (_mm256_unpacklo_epi16(c, d), _mm256_unpackhi_epi16(c, d));
    let pairs = [
        (
            _mm256_unpacklo_epi32(upper_left, lower_left),
            _mm256_unpackhi_epi32(upper_left, lower_left),
        ),
        (
            _mm256_unpacklo_epi32(upper_right, lower_right),
            _mm256_unpackhi_epi32(upper_right, lower_right),
        ),
    ];
    let ones = _mm256_set1_epi16(1);
    let mut sums = _mm256_setzero_si256();
    for (first, second) in pairs {
        const SWAPPED: i32 = 0b01_00_11_10;
        let mirrored = _mm256_shuffle_epi32::<SWAPPED>(second);
        for half in [_mm256_add_epi16(first, mirrored), _mm256_sub_epi16(first, mirrored)] {
            // |a + b| + |a - b| is twice the larger one of |a| and |b|
            let magnitudes = _mm256_abs_epi16(half);
            let larger = _mm256_max_epi16(magnitudes, _mm256_shuffle_epi32::<SWAPPED>(magnitudes));
            sums = _mm256_add_epi32(sums, _mm256_madd_epi16(larger, ones));
        }
    }
    sums
}

#[target_feature(enable = "avx2")]
pub fn transformed_difference<const WIDTH: usize>(one: Samples, other: Samples, height: usize) -> u32 {
    let (one, other) = (Rows::<WIDTH>::new(one, height), Rows::<WIDTH>::new(other, height));
    let rows = if WIDTH < 16 { 8 } else { 4 };
    let mut sums = _mm256_setzero_si256();
    for row in (0..height).step_by(rows) {
        for column in (0..WIDTH).step_by(16) {
            let mut differences = [_mm256_setzero_si256(); 4];
            for (down, difference) in differences.iter_mut().enumerate() {
                *difference = _mm256_sub_epi16(one.words(row + down, column), other.words(row + down, column));
            }
            sums = _mm256_add_epi32(sums, transformed_sums(differences));
        }
    }
    total_of_eighths(sums) / 2
}

#[target_feature(enable = "avx2")]
pub fn residual<const WIDTH: usize>(source: Samples, prediction: Samples, height: usize, output: &mut [i16]) {
    let (source, prediction) = (
        Rows::<WIDTH>::new(source, height),
        Rows::<WIDTH>::new(prediction, height),
    );
    if WIDTH == 4 {
        for (index, output) in output.as_chunks_mut().0.iter_mut().enumerate().take(height / 4) {
            let words = |rows: Rows<WIDTH>| _mm256_cvtepu8_epi16(rows.four(4 * index));
            store_16(_mm256_sub_epi16(words(source), words(prediction)), output);
        }
        return;
    }
    let zero = _mm256_setzero_si256();
    for (index, output) in output
        .as_chunks_mut::<32>()
        .0
        .iter_mut()
        .enumerate()
        .take(WIDTH * height / 32)
    {
        let row = index * 32 / WIDTH;
        // the quarters are in an order that the interleaving below restores
        const ORDER: i32 = 0b11_01_10_00;
        let source = _mm256_permute4x64_epi64::<ORDER>(source.some(row));
        let prediction = _mm256_permute4x64_epi64::<ORDER>(prediction.some(row));
        let lower = _mm256_sub_epi16(
            _mm256_unpacklo_epi8(source, zero),
            _mm256_unpacklo_epi8(prediction, zero),
        );
        let upper = _mm256_sub_epi16(
            _mm256_unpackhi_epi8(source, zero),
            _mm256_unpackhi_epi8(prediction, zero),
        );
        let (first, second) = output.split_at_mut(16);
        if let (Some(first), Some(second)) = (first.first_chunk_mut(), second.first_chunk_mut()) {
            store_16(lower, first);
            store_16(upper, second);
        }
    }
}

#[target_feature(enable = "avx2")]
pub fn scale(levels: &[i16], factor: i32, shift: u32, output: &mut [i16]) {
    let round = _mm256_set1_epi32(1 << shift >> 1);
    let (factor, shift) = (_mm256_set1_epi32(factor), _mm_cvtsi32_si128(shift as i32));
    for (levels, output) in levels.as_chunks().0.iter().zip(output.as_chunks_mut().0) {
        let levels = load_16(levels);
        let scaled = |half: __m128i| {
            let product = _mm256_mullo_epi32(_mm256_cvtepi16_epi32(half), factor);
            _mm256_sra_epi32(_mm256_add_epi32(product, round), shift)
        };
        let lower = scaled(_mm256_castsi256_si128(levels));
        let upper = scaled(_mm256_extracti128_si256::<1>(levels));
        store_16(
            _mm256_permute4x64_epi64::<0b11_01_10_00>(_mm256_packs_epi32(lower, upper)),
            output,
        );
    }
}
