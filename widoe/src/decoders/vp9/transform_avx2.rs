//! The transforms for 16 rows or columns at once with numbers of 16 bits, which AVX2 allows.

#![expect(
    clippy::inline_always,
    reason = "what is not compiled for AVX2 has to become a part of a function that is"
)]

use core::arch::x86_64::{
    __m256i, _mm_cvtsi32_si128, _mm_loadl_epi64, _mm_loadu_si32, _mm_loadu_si128, _mm_packus_epi16, _mm_storel_epi64,
    _mm_storeu_si32, _mm_storeu_si128, _mm256_add_epi16, _mm256_add_epi32, _mm256_castsi128_si256,
    _mm256_castsi256_si128, _mm256_cvtepu8_epi16, _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_madd_epi16,
    _mm256_max_epi16, _mm256_min_epi16, _mm256_packs_epi32, _mm256_permute4x64_epi64, _mm256_set1_epi16,
    _mm256_set1_epi32, _mm256_setzero_si256, _mm256_sra_epi16, _mm256_srai_epi32, _mm256_storeu_si256,
    _mm256_sub_epi16, _mm256_sub_epi32, _mm256_unpackhi_epi16, _mm256_unpacklo_epi16,
};

use super::{
    block::TransformSize,
    picture::Sample,
    reconstruction::{Output, Residual, by_shape, shift_of},
    residual::{Extent, TransformType},
    transform::{Cosine, ROUNDING_BITS, SINES, Sine, Step, Vector},
};
use crate::decoders::common::simd::avx2::{LANES, load_row, store_turned};

/// With coefficients whose magnitudes add up to no more, 16 bits are enough for the results of every step, as nothing
/// ever weighs more than about 1.4 of any of them.
pub(super) const NARROW_SUM: u32 = 1 << 14;
const SHIFT: i32 = ROUNDING_BITS as i32;

/// Sixteen numbers. Only functions with AVX2 make one, so whoever has one runs on a processor that supports it.
#[derive(Clone, Copy)]
struct Words(__m256i);

/// Two vectors whose numbers alternate, as the products of pairs need them.
#[derive(Clone, Copy)]
struct Pairs([__m256i; 2]);

/// Sums of products of 32 bits.
#[derive(Clone, Copy)]
struct Sums([__m256i; 2]);

impl Words {
    #[inline(always)]
    fn paired(self, other: Self) -> Pairs {
        // SAFETY: a value of this type exists only where AVX2 is supported.
        unsafe {
            Pairs([
                _mm256_unpacklo_epi16(self.0, other.0),
                _mm256_unpackhi_epi16(self.0, other.0),
            ])
        }
    }
}

impl Pairs {
    /// The first number of each pair times `first` and the second one times `second`.
    #[inline(always)]
    fn weighted(self, first: i32, second: i32) -> Sums {
        // SAFETY: a value of this type exists only where AVX2 is supported.
        unsafe {
            let factors = _mm256_set1_epi32(second << 16 | first & 0xffff);
            Sums([
                _mm256_madd_epi16(self.0[0], factors),
                _mm256_madd_epi16(self.0[1], factors),
            ])
        }
    }
}

impl Sums {
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: a value of this type exists only where AVX2 is supported.
        unsafe {
            Self([
                _mm256_add_epi32(self.0[0], other.0[0]),
                _mm256_add_epi32(self.0[1], other.0[1]),
            ])
        }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: a value of this type exists only where AVX2 is supported.
        unsafe {
            Self([
                _mm256_sub_epi32(self.0[0], other.0[0]),
                _mm256_sub_epi32(self.0[1], other.0[1]),
            ])
        }
    }

    #[inline(always)]
    fn rounded(self) -> Words {
        // SAFETY: a value of this type exists only where AVX2 is supported.
        unsafe {
            let half = _mm256_set1_epi32(1 << (SHIFT - 1));
            Words(_mm256_packs_epi32(
                _mm256_srai_epi32::<SHIFT>(_mm256_add_epi32(self.0[0], half)),
                _mm256_srai_epi32::<SHIFT>(_mm256_add_epi32(self.0[1], half)),
            ))
        }
    }
}

impl Vector for Words {
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: a value of this type exists only where AVX2 is supported.
        Self(unsafe { _mm256_add_epi16(self.0, other.0) })
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: a value of this type exists only where AVX2 is supported.
        Self(unsafe { _mm256_sub_epi16(self.0, other.0) })
    }

    #[inline(always)]
    fn negated(self) -> Self {
        // SAFETY: a value of this type exists only where AVX2 is supported.
        Self(unsafe { _mm256_sub_epi16(_mm256_setzero_si256(), self.0) })
    }

    #[inline(always)]
    fn rotated(x: Self, y: Self, cosine: i32, sine: i32) -> [Self; 2] {
        let pairs = x.paired(y);
        [
            pairs.weighted(cosine, -sine).rounded(),
            pairs.weighted(sine, cosine).rounded(),
        ]
    }

    #[inline(always)]
    fn rotated_pairs([one, other]: [[Self; 2]; 2], angles: [[i32; 2]; 2]) -> [[Self; 2]; 2] {
        let (one, other) = (one[0].paired(one[1]), other[0].paired(other[1]));
        let [[cosine, sine], [other_cosine, other_sine]] = angles;
        let (first, second) = (one.weighted(sine, cosine), one.weighted(cosine, -sine));
        let (other_first, other_second) = (
            other.weighted(other_sine, other_cosine),
            other.weighted(other_cosine, -other_sine),
        );
        [
            [first.add(other_first).rounded(), second.add(other_second).rounded()],
            [first.sub(other_first).rounded(), second.sub(other_second).rounded()],
        ]
    }

    #[inline(always)]
    fn inverse_sine_4([a, b, c, d]: [Self; 4]) -> [Self; 4] {
        let [sine1, sine2, sine3, sine4] = SINES;
        let (even, odd) = (a.paired(c), d.paired(b));
        [
            even.weighted(sine1, sine4).add(odd.weighted(sine2, sine3)).rounded(),
            even.weighted(sine2, -sine1).add(odd.weighted(-sine4, sine3)).rounded(),
            even.weighted(sine3, -sine3).add(odd.weighted(sine3, 0)).rounded(),
            even.weighted(sine1 + sine2, sine4 - sine1)
                .add(odd.weighted(sine2 - sine4, -sine3))
                .rounded(),
        ]
    }
}

/// Up to 16 of the first coefficients of a column of `N`, which are set to zero.
#[target_feature(enable = "avx2")]
#[inline]
fn take_column<const N: usize>(values: &mut [i32]) -> __m256i {
    const HALF: usize = LANES / 2;
    let mut lanes = [_mm256_setzero_si256(); 2];
    if let Some(values) = values.first_chunk_mut::<LANES>() {
        for (index, lanes) in lanes.iter_mut().enumerate() {
            // SAFETY: there are 16 values.
            *lanes = unsafe { _mm256_loadu_si256(values.as_ptr().add(index * HALF).cast()) };
        }
        *values = [0; LANES];
    } else {
        let mut all = [0; HALF];
        let count = values.len().min(HALF);
        all[..count].copy_from_slice(&values[..count]);
        values[..count].fill(0);
        // SAFETY: there are eight values.
        lanes[0] = unsafe { _mm256_loadu_si256(all.as_ptr().cast()) };
    }
    _mm256_permute4x64_epi64::<0b11_01_10_00>(_mm256_packs_epi32(lanes[0], lanes[1]))
}

/// Samples to which a residual of 16 bits is added.
pub(super) trait Target: Sample {
    /// Changes the first `N` samples, up to 16. The processor has to support AVX2.
    unsafe fn add_row<const N: usize>(row: &mut [Self], residual: __m256i, max: i32);
}

impl Target for u8 {
    #[inline(always)]
    unsafe fn add_row<const N: usize>(row: &mut [Self], residual: __m256i, _max: i32) {
        let row = &mut row[..N.min(LANES)];
        let place = row.as_mut_ptr();
        // SAFETY: the caller promises AVX2, and `row` has as many samples as are read and written.
        unsafe {
            let samples = match N {
                4 => _mm_loadu_si32(place.cast()),
                8 => _mm_loadl_epi64(place.cast()),
                _ => _mm_loadu_si128(place.cast()),
            };
            let sums = _mm256_add_epi16(_mm256_cvtepu8_epi16(samples), residual);
            let samples = _mm_packus_epi16(_mm256_castsi256_si128(sums), _mm256_extracti128_si256::<1>(sums));
            match N {
                4 => _mm_storeu_si32(place.cast(), samples),
                8 => _mm_storel_epi64(place.cast(), samples),
                _ => _mm_storeu_si128(place.cast(), samples),
            }
        }
    }
}

impl Target for u16 {
    #[inline(always)]
    unsafe fn add_row<const N: usize>(row: &mut [Self], residual: __m256i, max: i32) {
        let row = &mut row[..N.min(LANES)];
        let place = row.as_mut_ptr();
        // SAFETY: the caller promises AVX2, and `row` has as many samples as are read and written.
        unsafe {
            let samples = match N {
                4 => _mm256_castsi128_si256(_mm_loadl_epi64(place.cast())),
                8 => _mm256_castsi128_si256(_mm_loadu_si128(place.cast())),
                _ => _mm256_loadu_si256(place.cast()),
            };
            let sums = _mm256_max_epi16(_mm256_add_epi16(samples, residual), _mm256_setzero_si256());
            let samples = _mm256_min_epi16(sums, _mm256_set1_epi16(max as i16));
            match N {
                4 => _mm_storel_epi64(place.cast(), _mm256_castsi256_si128(samples)),
                8 => _mm_storeu_si128(place.cast(), _mm256_castsi256_si128(samples)),
                _ => _mm256_storeu_si256(place.cast(), samples),
            }
        }
    }
}

#[target_feature(enable = "avx2")]
fn add_transform<S: Target, R: Step<Words, N>, C: Step<Words, N>, const N: usize>(
    values: &mut [i32],
    extent: Extent,
    output: &mut Output<'_, S>,
) {
    let mut after_rows = [[0; N]; N];
    for first in (0..extent.rows).step_by(LANES) {
        let mut t = [Words(_mm256_setzero_si256()); N];
        for (to, column) in t.iter_mut().zip(values.as_chunks_mut::<N>().0).take(extent.columns) {
            *to = Words(take_column::<N>(&mut column[first..]));
        }
        R::apply(&mut t);
        store_turned::<N>(&t.map(|words| words.0), first, after_rows.as_flattened_mut());
    }
    let shift = shift_of(N);
    let half = _mm256_set1_epi16(1 << (shift - 1));
    let shift = _mm_cvtsi32_si128(shift as i32);
    for first in (0..N).step_by(LANES) {
        let mut t = [Words(_mm256_setzero_si256()); N];
        for (to, row) in t.iter_mut().zip(&after_rows[..extent.rows]) {
            *to = Words(load_row::<N>(&row[first..]));
        }
        C::apply(&mut t);
        for (row, words) in output.samples.chunks_mut(output.stride).zip(&t) {
            let residual = _mm256_sra_epi16(_mm256_add_epi16(words.0, half), shift);
            // SAFETY: this function is compiled for AVX2.
            unsafe { S::add_row::<N>(&mut row[first..], residual, output.max) };
        }
    }
}

/// Adds the residual, whose magnitudes add up to no more than [`NARROW_SUM`], to the prediction and sets the
/// coefficients back to zero.
#[target_feature(enable = "avx2")]
pub(super) fn add_residual<S: Target>(residual: Residual<'_>, mut output: Output<'_, S>) {
    let Residual { values, extent, .. } = residual;
    by_shape!(residual, add_transform::<S>(values, extent, &mut output));
}
