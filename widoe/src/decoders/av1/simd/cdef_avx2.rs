//! AVX2 version of the CDEF filter for 16 pixels at a time (two rows of an 8 wide block or four rows of a 4 wide one), equivalent to the scalar loops in `rav1d::cdef`.

use core::arch::x86_64::{
    __m128i, __m256i, _mm_add_epi16, _mm_add_epi32, _mm_cvtsi32_si128, _mm_hadd_epi16, _mm_loadl_epi64,
    _mm_loadu_si128, _mm_move_epi64, _mm_set1_epi16, _mm_setr_epi8, _mm_setzero_si128, _mm_shuffle_epi8,
    _mm_slli_si128, _mm_srl_epi16, _mm_srli_si128, _mm_sub_epi16, _mm_unpackhi_epi16, _mm_unpacklo_epi16,
    _mm_unpacklo_epi64, _mm256_abs_epi16, _mm256_add_epi16, _mm256_castsi256_si128, _mm256_extracti128_si256,
    _mm256_hadd_epi32, _mm256_madd_epi16, _mm256_max_epi16, _mm256_min_epi16, _mm256_min_epu16, _mm256_mullo_epi16,
    _mm256_mullo_epi32, _mm256_set_m128i, _mm256_set1_epi16, _mm256_set1_epi32, _mm256_setr_epi32,
    _mm256_setzero_si256, _mm256_sign_epi16, _mm256_srai_epi16, _mm256_srl_epi16, _mm256_storeu_si256,
    _mm256_subs_epi16, _mm256_subs_epu16,
};

use super::Sample as _;
use crate::decoders::av1::rav1d::{
    cdef::{Kernel, MISSING, Strength},
    include::{common::bitdepth::BitDepth, dav1d::picture::Rav1dPictureDataComponentOffset},
    strided::Strided as _,
};

const LANES: usize = 16;

/// Loads the samples from `index` on: two rows of 8 samples or four rows of 4.
#[inline]
#[target_feature(enable = "avx2")]
fn load<const W: usize>(samples: &[i16], index: usize, stride: usize) -> __m256i {
    let end = index + (LANES / W - 1) * stride + W;
    let Some(samples) = samples.get(index..end) else {
        return _mm256_set1_epi16(MISSING);
    };
    // SAFETY: `samples` ends with the last row, which holds `W` samples.
    let row = |row: usize| unsafe { samples.as_ptr().add(row * stride) };
    if W == 8 {
        // SAFETY: each row holds 16 readable bytes.
        unsafe {
            _mm256_set_m128i(
                _mm_loadu_si128(row(1).cast::<__m128i>()),
                _mm_loadu_si128(row(0).cast::<__m128i>()),
            )
        }
    } else {
        // SAFETY: each row holds 8 readable bytes.
        let quarter = |index: usize| unsafe { _mm_loadl_epi64(row(index).cast::<__m128i>()) };
        _mm256_set_m128i(
            _mm_unpacklo_epi64(quarter(2), quarter(3)),
            _mm_unpacklo_epi64(quarter(0), quarter(1)),
        )
    }
}

/// Missing samples, which are `i16::MIN`, are so far away that they give zero.
#[inline]
#[target_feature(enable = "avx2")]
fn constrain(diff: __m256i, threshold: __m256i, shift: __m128i) -> __m256i {
    let distance = _mm256_abs_epi16(diff);
    let reduced = _mm256_subs_epu16(threshold, _mm256_srl_epi16(distance, shift));
    _mm256_sign_epi16(_mm256_min_epu16(distance, reduced), diff)
}

/// Filters a block, which is 4 or 8 samples wide and high and begins at `index`, and writes it to the picture.
#[target_feature(enable = "avx2")]
pub(crate) fn filter<BD: BitDepth, const W: usize>(
    samples: &[i16],
    index: usize,
    stride: usize,
    h: usize,
    kernel: &Kernel,
    dst: Rav1dPictureDataComponentOffset,
) {
    let dst_stride = dst.pixel_stride::<BD>();
    let rows = LANES / W;
    for y in (0..h).step_by(rows) {
        let index = index + y * stride;
        let filtered = if kernel.primary.is_some() && kernel.secondary.is_some() {
            filter_rows::<W, true>(samples, index, stride, kernel)
        } else {
            filter_rows::<W, false>(samples, index, stride, kernel)
        };
        // SAFETY: this function runs only with AVX2.
        let filtered = unsafe { BD::Pixel::narrow(filtered) };
        for (row, from) in filtered.as_chunks::<W>().0.iter().enumerate() {
            let mut to = (dst + (y + row) as isize * dst_stride).slice_mut::<BD>(W);
            if let Some(to) = to.first_chunk_mut::<W>() {
                *to = *from;
            }
        }
    }
}

/// Difference of samples at some distances to those of the block, limited by a strength.
struct Taps {
    samples: __m256i,
    min: __m256i,
    max: __m256i,
}

impl Taps {
    /// Sum of the changes that the samples in `others` ask for.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn sum<const IS_CLAMPED: bool, const N: usize>(&mut self, others: [__m256i; N], strength: Strength) -> __m256i {
        let threshold = _mm256_set1_epi16(strength.value as i16);
        let shift = _mm_cvtsi32_si128(strength.shift);
        let mut sum = _mm256_setzero_si256();
        for other in others {
            let change = constrain(_mm256_subs_epi16(other, self.samples), threshold, shift);
            sum = _mm256_add_epi16(sum, change);
            if IS_CLAMPED {
                self.min = _mm256_min_epu16(other, self.min);
                self.max = _mm256_max_epi16(other, self.max);
            }
        }
        sum
    }
}

#[inline]
#[target_feature(enable = "avx2")]
fn filter_rows<const W: usize, const IS_CLAMPED: bool>(
    samples: &[i16],
    index: usize,
    stride: usize,
    kernel: &Kernel,
) -> __m256i {
    let at = |offset: isize| load::<W>(samples, index.wrapping_add_signed(offset), stride);
    let block = at(0);
    let mut taps = Taps {
        samples: block,
        min: block,
        max: block,
    };
    let mut sum = _mm256_setzero_si256();
    if let Some((strength, weights)) = kernel.primary {
        for (weight, offset) in weights.into_iter().zip(kernel.primary_offsets) {
            let changes = taps.sum::<IS_CLAMPED, _>([at(offset), at(-offset)], strength);
            sum = _mm256_add_epi16(sum, _mm256_mullo_epi16(changes, _mm256_set1_epi16(weight as i16)));
        }
    }
    if let Some(strength) = kernel.secondary {
        let [[near, far], [other_near, other_far]] = kernel.secondary_offsets;
        let near = taps.sum::<IS_CLAMPED, _>([at(near), at(-near), at(other_near), at(-other_near)], strength);
        let far = taps.sum::<IS_CLAMPED, _>([at(far), at(-far), at(other_far), at(-other_far)], strength);
        sum = _mm256_add_epi16(sum, _mm256_add_epi16(far, _mm256_add_epi16(near, near)));
    }
    let negative = _mm256_srai_epi16::<15>(sum);
    let delta = _mm256_srai_epi16::<4>(_mm256_add_epi16(_mm256_add_epi16(sum, negative), _mm256_set1_epi16(8)));
    let filtered = _mm256_add_epi16(block, delta);
    if IS_CLAMPED {
        _mm256_max_epi16(_mm256_min_epi16(filtered, taps.max), taps.min)
    } else {
        filtered
    }
}

/// Weights of the squared sums of each pair of lines that lie as far from the middle one.
#[inline]
#[target_feature(enable = "avx2")]
fn diagonal_weights() -> __m256i {
    _mm256_setr_epi32(840, 420, 280, 210, 168, 140, 120, 105)
}

/// The same for the directions between a diagonal and an axis.
#[inline]
#[target_feature(enable = "avx2")]
fn steep_weights() -> __m256i {
    _mm256_setr_epi32(420, 210, 140, 105, 105, 105, 105, 105)
}

/// Sums along the lines of a direction, for which each row moves to the right by its number of lanes. Returns the first
/// 8 lines and the others.
macro_rules! sum_lines {
    ($rows:expr, [$($place:literal),*]) => {{
        let (mut first, mut second) = (_mm_setzero_si128(), _mm_setzero_si128());
        let mut rows = $rows.into_iter();
        $(
            if let Some(row) = rows.next() {
                first = _mm_add_epi16(first, _mm_slli_si128::<{ 2 * $place }>(row));
                second = _mm_add_epi16(second, _mm_srli_si128::<{ 16 - 2 * $place }>(row));
            }
        )*
        (first, second)
    }};
}

/// Squares of the sums, weighted. `second` has the lines from the last one backwards.
#[inline]
#[target_feature(enable = "avx2")]
fn weigh_lines(first: __m128i, second: __m128i, weights: __m256i) -> __m256i {
    let sums = _mm256_set_m128i(_mm_unpackhi_epi16(first, second), _mm_unpacklo_epi16(first, second));
    _mm256_mullo_epi32(_mm256_madd_epi16(sums, sums), weights)
}

/// How well each of the eight directions describes the block of 8x8 samples at the start, whose rows are `stride`
/// apart. The samples have `more_bits` than 8 and count from the middle of their range.
#[target_feature(enable = "avx2")]
pub(crate) fn direction_costs(samples: &[i16], stride: usize, more_bits: u8) -> [u32; 8] {
    let samples = &samples[..7 * stride + 8];
    let (shift, middle) = (_mm_cvtsi32_si128(more_bits.into()), _mm_set1_epi16(128));
    let mut rows = [_mm_setzero_si128(); 8];
    for (y, row) in rows.iter_mut().enumerate() {
        // SAFETY: the last row begins at `7 * stride` and still has eight samples.
        let samples = unsafe { _mm_loadu_si128(samples.as_ptr().add(y * stride).cast::<__m128i>()) };
        *row = _mm_sub_epi16(_mm_srl_epi16(samples, shift), middle);
    }
    let zero = _mm_setzero_si128();
    // two rows of four pairs each
    let pairs = [
        _mm_hadd_epi16(rows[0], rows[1]),
        _mm_hadd_epi16(rows[2], rows[3]),
        _mm_hadd_epi16(rows[4], rows[5]),
        _mm_hadd_epi16(rows[6], rows[7]),
    ];
    let row_sums = _mm_hadd_epi16(_mm_hadd_epi16(pairs[0], pairs[1]), _mm_hadd_epi16(pairs[2], pairs[3]));
    let two_rows = [
        _mm_add_epi16(rows[0], rows[1]),
        _mm_add_epi16(rows[2], rows[3]),
        _mm_add_epi16(rows[4], rows[5]),
        _mm_add_epi16(rows[6], rows[7]),
    ];
    let column_sums = _mm_add_epi16(
        _mm_add_epi16(two_rows[0], two_rows[1]),
        _mm_add_epi16(two_rows[2], two_rows[3]),
    );
    let pair_rows = [
        _mm_move_epi64(pairs[0]),
        _mm_srli_si128::<8>(pairs[0]),
        _mm_move_epi64(pairs[1]),
        _mm_srli_si128::<8>(pairs[1]),
        _mm_move_epi64(pairs[2]),
        _mm_srli_si128::<8>(pairs[2]),
        _mm_move_epi64(pairs[3]),
        _mm_srli_si128::<8>(pairs[3]),
    ];

    // 15 lines, the last of which comes first
    let diagonal_order = _mm_setr_epi8(12, 13, 10, 11, 8, 9, 6, 7, 4, 5, 2, 3, 0, 1, 14, 15);
    // 11 lines
    let steep_order = _mm_setr_epi8(4, 5, 2, 3, 0, 1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1);
    let axis = |sums: __m128i| weigh_lines(sums, zero, _mm256_set1_epi32(105));
    let diagonal = |(first, second): (__m128i, __m128i)| {
        weigh_lines(first, _mm_shuffle_epi8(second, diagonal_order), diagonal_weights())
    };
    let steep = |(first, second): (__m128i, __m128i)| {
        weigh_lines(first, _mm_shuffle_epi8(second, steep_order), steep_weights())
    };
    let costs = [
        diagonal(sum_lines!(rows, [0, 1, 2, 3, 4, 5, 6, 7])),
        steep(sum_lines!(pair_rows, [0, 1, 2, 3, 4, 5, 6, 7])),
        axis(row_sums),
        steep(sum_lines!(pair_rows, [7, 6, 5, 4, 3, 2, 1, 0])),
        diagonal(sum_lines!(rows, [7, 6, 5, 4, 3, 2, 1, 0])),
        steep(sum_lines!(two_rows, [3, 2, 1, 0])),
        axis(column_sums),
        steep(sum_lines!(two_rows, [0, 1, 2, 3])),
    ];
    let add = |costs: [__m256i; 4]| {
        let sums = _mm256_hadd_epi32(
            _mm256_hadd_epi32(costs[0], costs[1]),
            _mm256_hadd_epi32(costs[2], costs[3]),
        );
        _mm_add_epi32(_mm256_castsi256_si128(sums), _mm256_extracti128_si256::<1>(sums))
    };
    let costs = _mm256_set_m128i(
        add([costs[4], costs[5], costs[6], costs[7]]),
        add([costs[0], costs[1], costs[2], costs[3]]),
    );
    let mut result = [0; 8];
    // SAFETY: `result` holds exactly 32 writable bytes.
    unsafe { _mm256_storeu_si256(result.as_mut_ptr().cast::<__m256i>(), costs) };
    result
}

/// Differential check of [`filter_rows`] against [`filter_sample`], driven by arbitrary bytes; panics on a mismatch.
#[cfg(test)]
pub(crate) fn check_against_reference(data: &[u8]) {
    use crate::decoders::av1::rav1d::cdef::filter_sample;

    /// Samples of a row of the test, of which 12 rows and columns are filled.
    const STRIDE: usize = 13;
    const FIRST: usize = 2 * STRIDE + 2;

    if !is_x86_feature_detected!("avx2") {
        return;
    }
    let mut bytes = data.iter().copied().cycle();
    let mut next = move || bytes.next().unwrap_or(0);
    let depth = [8, 10, 12][usize::from(next() % 3)];
    let mut samples = [0i16; 12 * STRIDE];
    for sample in &mut samples {
        let (high, low) = (next(), next());
        *sample = if high == 0xff {
            MISSING
        } else {
            (i16::from(high) << 8 | i16::from(low)) & ((1 << depth) - 1)
        };
    }
    for y in 0..8 {
        for x in 0..8 {
            let sample = &mut samples[FIRST + y * STRIDE + x];
            *sample = (*sample).max(0);
        }
    }
    let flags = next();
    let primary = if flags.is_multiple_of(4) {
        0
    } else {
        1 + i32::from(next() % 15)
    };
    let secondary = if primary != 0 && flags & 4 == 0 {
        0
    } else {
        [1, 2, 4][usize::from(next() % 3)]
    };
    let strengths = [primary, secondary].map(|strength| strength << (depth - 8));
    let damping = 3 + i32::from(next() % 4) + depth - 8;
    let direction = usize::from(next() % 8);
    let kernel = Kernel::new(strengths, direction, damping, (depth - 8) as u8, STRIDE).unwrap();
    for w in [4, 8] {
        let mut got = [0i16; LANES];
        // SAFETY: AVX2 support was checked above, and `got` holds exactly 32 writable bytes.
        unsafe {
            let filtered = match (w, primary != 0 && secondary != 0) {
                (4, true) => filter_rows::<4, true>(&samples, FIRST, STRIDE, &kernel),
                (4, false) => filter_rows::<4, false>(&samples, FIRST, STRIDE, &kernel),
                (_, true) => filter_rows::<8, true>(&samples, FIRST, STRIDE, &kernel),
                (_, false) => filter_rows::<8, false>(&samples, FIRST, STRIDE, &kernel),
            };
            _mm256_storeu_si256(got.as_mut_ptr().cast::<__m256i>(), filtered);
        }
        for (index, &got) in got.iter().enumerate() {
            let (x, y) = (index % w, index / w);
            let want = filter_sample(&samples, FIRST + y * STRIDE + x, &kernel);
            assert_eq!(
                i32::from(got),
                want,
                "x {x} y {y} width {w} direction {direction} depth {depth}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::av1::rav1d::cdef::portable_direction_costs;

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 16) as u32
        }
    }

    #[test]
    fn avx2_row_matches_the_scalar_reference() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for _ in 0..20_000 {
            let bytes: Vec<u8> = (0..300).map(|_| rng.next() as u8).collect();
            check_against_reference(&bytes);
        }
    }

    #[test]
    fn costs_of_directions_match_the_portable_ones() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }
        let mut rng = Rng(0x2545_f491_4f6c_dd1d);
        for round in 0..20_000 {
            let mut rows = [[0i16; 8]; 8];
            for sample in rows.as_flattened_mut() {
                let random = rng.next();
                *sample = match round % 3 {
                    0 => i16::from(random as i8),
                    1 => {
                        if random & 1 == 0 {
                            -128
                        } else {
                            127
                        }
                    }
                    _ => -128,
                };
            }
            let more_bits = (round % 5) as u8;
            let samples = rows.map(|row| row.map(|sample| (sample + 128) << more_bits));
            // SAFETY: AVX2 support was checked above.
            let costs = unsafe { direction_costs(samples.as_flattened(), 8, more_bits) };
            assert_eq!(costs, portable_direction_costs(&rows), "{rows:?}");
        }
    }

    #[test]
    fn extreme_inputs_match_the_scalar_reference() {
        for fill in [0x00u8, 0xff, 0x7f, 0x80] {
            for depth_selector in 0..3u8 {
                let mut bytes = vec![fill; 300];
                bytes[0] = depth_selector;
                check_against_reference(&bytes);
            }
        }
    }
}
