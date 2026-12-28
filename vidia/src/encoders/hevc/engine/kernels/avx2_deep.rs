//! Differences of blocks of 10 bits for processors with AVX2. Widths are 4, 8 or multiples of 16, heights multiples of four.

use std::arch::x86_64::{
    __m128i, __m256i, _mm_add_epi32, _mm_cvtsi64_si128, _mm_cvtsi128_si32, _mm_loadu_si128, _mm_shuffle_epi32,
    _mm_unpacklo_epi64, _mm256_abs_epi16, _mm256_add_epi32, _mm256_avg_epu16, _mm256_castsi128_si256,
    _mm256_castsi256_si128, _mm256_extracti128_si256, _mm256_inserti128_si256, _mm256_loadu_si256, _mm256_madd_epi16,
    _mm256_set1_epi16, _mm256_setzero_si256, _mm256_sub_epi16,
};

use super::Samples;

const LANES: usize = 16;

/// A block whose samples were checked to be there.
#[derive(Clone, Copy)]
struct Rows<const WIDTH: usize> {
    first: *const u16,
    stride: usize,
    height: usize,
}

/// Rows in one vector.
const fn step<const WIDTH: usize>() -> usize {
    if WIDTH < LANES { LANES / WIDTH } else { 1 }
}

impl<const WIDTH: usize> Rows<WIDTH> {
    #[inline]
    fn new((samples, stride): Samples<u16>, height: usize) -> Self {
        assert!(height > 0 && height.is_multiple_of(4) && samples.len() >= (height - 1) * stride + WIDTH);
        Self {
            first: samples.as_ptr(),
            stride,
            height,
        }
    }

    /// 16 samples from a column on, for narrower blocks those of the next `step` rows.
    #[target_feature(enable = "avx2")]
    #[inline]
    fn some(&self, row: usize, column: usize) -> __m256i {
        debug_assert!(row + step::<WIDTH>() <= self.height && column < WIDTH);
        // SAFETY: callers go through the rows and columns in steps, so all these samples are in the block, which is known to be there.
        unsafe {
            let at = |down: usize| self.first.add((row + down) * self.stride + column);
            let half = |down: usize| -> __m128i {
                if WIDTH == 4 {
                    let load = |down| _mm_cvtsi64_si128(at(down).cast::<i64>().read_unaligned());
                    _mm_unpacklo_epi64(load(down), load(down + 1))
                } else {
                    _mm_loadu_si128(at(down).cast())
                }
            };
            if WIDTH < LANES {
                _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(half(0)), half(step::<WIDTH>() / 2))
            } else {
                _mm256_loadu_si256(at(0).cast())
            }
        }
    }
}

#[target_feature(enable = "avx2")]
#[inline]
fn total(sums: __m256i) -> u32 {
    let half = _mm_add_epi32(_mm256_castsi256_si128(sums), _mm256_extracti128_si256::<1>(sums));
    let quarter = _mm_add_epi32(half, _mm_shuffle_epi32::<0b10_11>(half));
    (_mm_cvtsi128_si32(quarter) + _mm_cvtsi128_si32(_mm_shuffle_epi32::<1>(quarter))) as u32
}

/// Sum of the absolute differences of a block to one that `prediction` gives, by row and column.
#[target_feature(enable = "avx2")]
#[inline]
fn sum<const WIDTH: usize, const BLOCKS: usize>(
    source: Samples<u16>,
    blocks: [Samples<u16>; BLOCKS],
    height: usize,
) -> u32 {
    let source = Rows::<WIDTH>::new(source, height);
    let blocks = blocks.map(|block| Rows::<WIDTH>::new(block, height));
    let ones = _mm256_set1_epi16(1);
    let mut sums = _mm256_setzero_si256();
    for row in (0..height).step_by(step::<WIDTH>()) {
        for column in (0..WIDTH).step_by(LANES) {
            let mut mean = blocks[0].some(row, column);
            for block in &blocks[1..] {
                mean = _mm256_avg_epu16(mean, block.some(row, column));
            }
            let differences = _mm256_abs_epi16(_mm256_sub_epi16(source.some(row, column), mean));
            sums = _mm256_add_epi32(sums, _mm256_madd_epi16(differences, ones));
        }
    }
    total(sums)
}

/// Difference of `source` to the block itself, or to its mean with the second one, which is then averaged with the third one.
#[target_feature(enable = "avx2")]
pub fn difference<const WIDTH: usize>(source: Samples<u16>, blocks: [Option<Samples<u16>>; 3], height: usize) -> u32 {
    match blocks {
        [Some(first), None, None] => sum::<WIDTH, 1>(source, [first], height),
        [Some(first), Some(second), None] | [Some(first), None, Some(second)] => {
            sum::<WIDTH, 2>(source, [first, second], height)
        }
        [Some(first), Some(second), Some(third)] => sum::<WIDTH, 3>(source, [first, second, third], height),
        _ => 0,
    }
}
