//! Inverse discrete cosine transform of 8x8 blocks.

use std::ops::{Add, Mul, Shr, Sub};

use super::Block;

const PRECISION: u32 = 13;
/// Bits of fraction kept between the two passes.
const KEPT: u32 = 3;
/// The two passes together divide by eight, all of it at the end.
const FIRST_SHIFT: u32 = PRECISION - KEPT;
const SECOND_SHIFT: u32 = PRECISION + KEPT + 3;
/// Beyond it, which only test streams reach, the second pass could overflow 32 bits.
const LARGEST: i32 = 1 << 15;

/// cos(k pi / 16) * sqrt(2) for k from 1 to 7. The fourth would be 8192; less than that takes halves towards zero like the
/// transform of ffmpeg, so that errors do not add up in long chains of its pictures.
const C1: i32 = 11363;
const C2: i32 = 10703;
const C3: i32 = 9633;
const C4: i32 = 8191;
const C5: i32 = 6437;
const C6: i32 = 4433;
const C7: i32 = 2260;

type Lanes<T> = [T; 8];

/// Numbers that a pass computes with.
trait Number:
    Copy + From<i32> + Add<Output = Self> + Sub<Output = Self> + Mul<Output = Self> + Shr<u32, Output = Self>
{
}

impl Number for i32 {}
impl Number for i64 {}

#[inline]
fn combine<T: Number>(lanes: [&Lanes<T>; 4], factors: [i32; 4]) -> Lanes<T> {
    let factors = factors.map(T::from);
    std::array::from_fn(|lane| {
        let products = lanes[0][lane] * factors[0] + lanes[1][lane] * factors[1];
        products + lanes[2][lane] * factors[2] + lanes[3][lane] * factors[3]
    })
}

/// Transforms the eight columns at once.
#[inline]
fn pass<T: Number, const SHIFT: u32>(rows: &[Lanes<T>; 8]) -> [Lanes<T>; 8] {
    let [x0, x1, x2, x3, x4, x5, x6, x7] = rows;
    let even = [x0, x4, x2, x6];
    let odd = [x1, x3, x5, x7];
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
    let half = T::from(1 << (SHIFT - 1));
    let mut out = [[T::from(0); 8]; 8];
    for row in 0..4 {
        for lane in 0..8 {
            let (even, odd) = (even[row][lane] + half, odd[row][lane]);
            out[row][lane] = (even + odd) >> SHIFT;
            out[7 - row][lane] = (even - odd) >> SHIFT;
        }
    }
    out
}

#[inline]
fn transpose<T: Copy>(rows: &[Lanes<T>; 8]) -> [Lanes<T>; 8] {
    std::array::from_fn(|row| std::array::from_fn(|column| rows[column][row]))
}

pub fn inverse(block: &mut Block) {
    if block[1..].iter().all(|&value| value == 0) {
        let half = (block[0] * C4 + (1 << (FIRST_SHIFT - 1))) >> FIRST_SHIFT;
        block.fill((half * C4 + (1 << (SECOND_SHIFT - 1))) >> SECOND_SHIFT);
        return;
    }
    #[cfg(target_arch = "x86_64")]
    if crate::decoders::common::simd::has_avx2() {
        // SAFETY: the processor was just asked for AVX2.
        if unsafe { avx2::inverse(block) } {
            return;
        }
    }
    inverse_with_any_numbers(block);
}

fn inverse_with_any_numbers(block: &mut Block) {
    let (rows, _) = block.as_chunks::<8>();
    let rows: [Lanes<i32>; 8] = std::array::from_fn(|row| rows[row]);
    let half = transpose(&pass::<_, FIRST_SHIFT>(&transpose(&rows)));
    let largest = half
        .as_flattened()
        .iter()
        .fold(0, |largest, value| largest.max(value.abs()));
    if largest <= LARGEST {
        block.copy_from_slice(pass::<_, SECOND_SHIFT>(&half).as_flattened());
    } else {
        let full = pass::<_, SECOND_SHIFT>(&half.map(|lanes| lanes.map(i64::from)));
        for (value, wide) in block.iter_mut().zip(full.as_flattened()) {
            *value = *wide as i32;
        }
    }
}

/// The same sums with numbers of 16 bits, two products at a time.
#[cfg(target_arch = "x86_64")]
mod avx2 {
    use std::arch::x86_64::{
        __m128i, __m256i, _mm_unpackhi_epi16, _mm_unpacklo_epi16, _mm256_add_epi32, _mm256_castsi256_si128,
        _mm256_cmpeq_epi16, _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_madd_epi16, _mm256_movemask_epi8,
        _mm256_or_si256, _mm256_packs_epi32, _mm256_permute4x64_epi64, _mm256_set_m128i, _mm256_set1_epi16,
        _mm256_set1_epi32, _mm256_srai_epi32, _mm256_storeu_si256, _mm256_sub_epi32, _mm256_unpackhi_epi16,
        _mm256_unpacklo_epi16,
    };

    use super::{Block, C1, C2, C3, C4, C5, C6, C7, FIRST_SHIFT, SECOND_SHIFT};

    /// Rows of eight numbers, two in each vector.
    type Pairs = [__m256i; 4];

    /// Joins the numbers of two vectors. The second result tells whether all of them fit.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn narrow(first: __m256i, second: __m256i) -> (__m256i, bool) {
        let packed = _mm256_permute4x64_epi64::<0xD8>(_mm256_packs_epi32(first, second));
        let is_high = _mm256_cmpeq_epi16(packed, _mm256_set1_epi16(i16::MAX));
        let is_low = _mm256_cmpeq_epi16(packed, _mm256_set1_epi16(i16::MIN));
        (packed, _mm256_movemask_epi8(_mm256_or_si256(is_high, is_low)) == 0)
    }

    /// Transforms the eight columns at once.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn pass<const SHIFT: i32>(rows: Pairs) -> [__m256i; 8] {
        let half_of = |pair: __m256i, is_second: bool| -> __m128i {
            if is_second {
                _mm256_extracti128_si256::<1>(pair)
            } else {
                _mm256_castsi256_si128(pair)
            }
        };
        let row = |index: usize| half_of(rows[index / 2], index % 2 == 1);
        // the numbers of two rows side by side, in the order of the lanes
        let join = |a: usize, b: usize| {
            let (a, b) = (row(a), row(b));
            _mm256_set_m128i(_mm_unpackhi_epi16(a, b), _mm_unpacklo_epi16(a, b))
        };
        let sum = |pairs: __m256i, first: i32, second: i32| {
            _mm256_madd_epi16(pairs, _mm256_set1_epi32(second << 16 | first & 0xFFFF))
        };
        let (x04, x26, x13, x57) = (join(0, 4), join(2, 6), join(1, 3), join(5, 7));
        let half = _mm256_set1_epi32(1 << (SHIFT - 1));
        let (outer, inner) = (
            _mm256_add_epi32(sum(x04, C4, C4), half),
            _mm256_add_epi32(sum(x04, C4, -C4), half),
        );
        let (wide, narrow) = (sum(x26, C2, C6), sum(x26, C6, -C2));
        let even = [
            _mm256_add_epi32(outer, wide),
            _mm256_add_epi32(inner, narrow),
            _mm256_sub_epi32(inner, narrow),
            _mm256_sub_epi32(outer, wide),
        ];
        let odd = [
            _mm256_add_epi32(sum(x13, C1, C3), sum(x57, C5, C7)),
            _mm256_add_epi32(sum(x13, C3, -C7), sum(x57, -C1, -C5)),
            _mm256_add_epi32(sum(x13, C5, -C1), sum(x57, C7, C3)),
            _mm256_add_epi32(sum(x13, C7, -C5), sum(x57, C3, -C1)),
        ];
        let above = |index: usize| _mm256_srai_epi32::<SHIFT>(_mm256_add_epi32(even[index], odd[index]));
        let below = |index: usize| _mm256_srai_epi32::<SHIFT>(_mm256_sub_epi32(even[index], odd[index]));
        [
            above(0),
            above(1),
            above(2),
            above(3),
            below(3),
            below(2),
            below(1),
            below(0),
        ]
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    fn transpose(rows: Pairs) -> Pairs {
        // rows 0, 1 | 2, 3 | 4, 5 | 6, 7 become 0, 4 | 1, 5 | 2, 6 | 3, 7
        let mix = |a: __m256i, b: __m256i| {
            let (a, b) = (_mm256_permute4x64_epi64::<0xD8>(a), _mm256_permute4x64_epi64::<0xD8>(b));
            (_mm256_unpacklo_epi16(a, b), _mm256_unpackhi_epi16(a, b))
        };
        // after three rounds of merging the first with the second half every number is at its place
        let round = |rows: Pairs| -> Pairs {
            let (a, b) = mix(rows[0], rows[2]);
            let (c, d) = mix(rows[1], rows[3]);
            [a, b, c, d]
        };
        round(round(round(rows)))
    }

    /// Returns false, without a change, for blocks with numbers that do not fit into 16 bits on the way.
    #[target_feature(enable = "avx2")]
    pub(super) fn inverse(block: &mut Block) -> bool {
        let (vectors, _) = block.as_chunks_mut::<8>();
        let load = |index: usize| {
            // SAFETY: every chunk has 32 bytes.
            unsafe { _mm256_loadu_si256(vectors[index].as_ptr().cast()) }
        };
        let (a, b) = (narrow(load(0), load(1)), narrow(load(2), load(3)));
        let (c, d) = (narrow(load(4), load(5)), narrow(load(6), load(7)));
        if !(a.1 && b.1 && c.1 && d.1) {
            return false;
        }
        let half = pass::<{ FIRST_SHIFT as i32 }>(transpose([a.0, b.0, c.0, d.0]));
        let (a, b) = (narrow(half[0], half[1]), narrow(half[2], half[3]));
        let (c, d) = (narrow(half[4], half[5]), narrow(half[6], half[7]));
        if !(a.1 && b.1 && c.1 && d.1) {
            return false;
        }
        let full = pass::<{ SECOND_SHIFT as i32 }>(transpose([a.0, b.0, c.0, d.0]));
        for (row, values) in vectors.iter_mut().zip(full) {
            // SAFETY: every chunk has 32 bytes.
            unsafe { _mm256_storeu_si256(row.as_mut_ptr().cast(), values) };
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::PI;

    use super::*;

    fn exact(block: &Block) -> [f64; 64] {
        let scale = |k: usize| if k == 0 { 0.5_f64.sqrt() } else { 1.0 };
        let cosine = |x: usize, k: usize| ((2 * x + 1) as f64 * k as f64 * PI / 16.0).cos() * scale(k);
        std::array::from_fn(|at| {
            let (y, x) = (at / 8, at % 8);
            let sum: f64 = (0..64)
                .map(|k| f64::from(block[k]) * cosine(y, k / 8) * cosine(x, k % 8))
                .sum();
            sum / 4.0
        })
    }

    #[test]
    fn a_single_coefficient_is_no_special_case() {
        for value in [-2048, -77, 5, 300, 2047] {
            let mut block = [0; 64];
            block[0] = value;
            let mut rows = [[0; 8]; 8];
            rows[0][0] = value;
            let expected = pass::<i32, SECOND_SHIFT>(&transpose(&pass::<i32, FIRST_SHIFT>(&transpose(&rows))));
            inverse(&mut block);
            assert_eq!(&block, expected.as_flattened());
        }
    }

    fn numbers() -> impl FnMut(i32) -> i32 {
        let mut state = 1_u32;
        move |limit| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (state >> 8) as i32 % (2 * limit) - limit
        }
    }

    #[test]
    fn all_ways_give_the_same() {
        let mut random = numbers();
        for limit in [3, 300, 2048, 1 << 14] {
            for _ in 0..200 {
                let block: Block = std::array::from_fn(|_| random(limit));
                let (mut fast, mut plain) = (block, block);
                inverse(&mut fast);
                inverse_with_any_numbers(&mut plain);
                assert_eq!(fast, plain);
            }
        }
    }

    #[test]
    fn close_to_the_definition() {
        let mut random = numbers();
        for limit in [5, 300, 2048] {
            let mut squares = 0.0;
            for _ in 0..200 {
                let mut block: Block = std::array::from_fn(|k| {
                    if k % 3 == 0 {
                        random(limit) / (1 + k as i32 / 8)
                    } else {
                        0
                    }
                });
                let expected = exact(&block);
                inverse(&mut block);
                for (value, expected) in block.into_iter().zip(expected) {
                    let error = f64::from(value) - expected;
                    assert!(error.abs() < 1.01, "{value} {expected}");
                    squares += error * error;
                }
            }
            // rounding alone gives 1/12
            assert!(squares / (200.0 * 64.0) < 0.09);
        }
    }
}
