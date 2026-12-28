//! The filters of interpolation for processors with AVX2.

use std::arch::x86_64::{
    __m128i, __m256i, _mm_cvtsi32_si128, _mm_loadu_si128, _mm_unpackhi_epi8, _mm_unpacklo_epi8, _mm256_add_epi16,
    _mm256_add_epi32, _mm256_loadu_si256, _mm256_madd_epi16, _mm256_maddubs_epi16, _mm256_packs_epi32,
    _mm256_set_m128i, _mm256_set1_epi16, _mm256_set1_epi32, _mm256_setzero_si256, _mm256_shuffle_epi8,
    _mm256_sra_epi32, _mm256_storeu_si256, _mm256_sub_epi16, _mm256_sub_epi32, _mm256_unpackhi_epi16,
    _mm256_unpacklo_epi16,
};

use super::{BlockSize, PREDICTION_STRIDE, Pass, widen_rows};
use crate::decoders::hevc::format::{Level, Sample};

/// Results of one step.
const LANES: usize = 16;
const HALF: usize = LANES / 2;
/// Of the filter for luma.
const MOST_PAIRS: usize = 4;

/// Integers of 16 bits.
pub trait Word: Copy + Default {}

impl Word for i16 {}
/// Samples have at most 12 bits here.
impl Word for u16 {}

/// 16 bytes that begin at a place, with zeros behind the end of the input.
#[inline]
#[target_feature(enable = "avx2")]
fn bytes(input: &[u8], place: usize) -> __m128i {
    let load = |values: &[u8; LANES]| {
        // SAFETY: the array has the size of the vector, and the load needs no alignment.
        unsafe { _mm_loadu_si128(values.as_ptr().cast()) }
    };
    let rest = &input[place..];
    rest.first_chunk().map_or_else(|| load(&padded(rest)), load)
}

#[inline]
#[target_feature(enable = "avx2")]
fn words<T: Word>(input: &[T], place: usize) -> __m256i {
    let load = |values: &[T; LANES]| {
        // SAFETY: a `Word` has 16 bits, so the array has the size of the vector, and the load needs no alignment.
        unsafe { _mm256_loadu_si256(values.as_ptr().cast()) }
    };
    let rest = &input[place..];
    rest.first_chunk().map_or_else(|| load(&padded(rest)), load)
}

/// Only the last columns of the last rows of a picture have fewer values behind them than a vector.
#[cold]
fn padded<T: Copy + Default>(rest: &[T]) -> [T; LANES] {
    let mut values = [T::default(); LANES];
    values[..rest.len()].copy_from_slice(rest);
    values
}

#[inline]
#[target_feature(enable = "avx2")]
fn store(target: &mut [i16; LANES], values: __m256i) {
    // SAFETY: the array has the size of the vector, and the store needs no alignment.
    unsafe { _mm256_storeu_si256(target.as_mut_ptr().cast(), values) }
}

/// By pairs of taps: where the two samples for eight neighbouring results are, the same for both halves of a vector.
static PLACES: [[u8; 2 * LANES]; MOST_PAIRS] = {
    let mut places = [[0; 2 * LANES]; MOST_PAIRS];
    let mut index = 0;
    while index < MOST_PAIRS * 2 * LANES {
        let (pair, byte) = (index / (2 * LANES), index % (2 * LANES));
        places[pair][byte] = (2 * pair + byte % LANES / 2 + byte % 2) as u8;
        index += 1;
    }
    places
};

/// Of 8 bit samples, whose results need no shift.
#[target_feature(enable = "avx2")]
pub fn filter_bytes<const TAPS: usize>(samples: &[u8], taps: &[i16; TAPS], pass: Pass, target: &mut [i16]) {
    let mut factors = [_mm256_setzero_si256(); MOST_PAIRS];
    for (factors, pair) in factors.iter_mut().zip(taps.as_chunks::<2>().0) {
        *factors = _mm256_set1_epi16(i16::from_le_bytes(pair.map(|tap| tap as u8)));
    }
    let factors = &factors[..TAPS / 2];
    // SAFETY: the arrays have the size of the vector, and the load needs no alignment.
    let places = PLACES
        .each_ref()
        .map(|places| unsafe { _mm256_loadu_si256(places.as_ptr().cast()) });
    let offset = _mm256_set1_epi16(pass.offset as i16);
    let step = pass.step;
    for (y, target) in target.as_chunks_mut::<PREDICTION_STRIDE>().0[..pass.size.height]
        .iter_mut()
        .enumerate()
    {
        let row = &samples[y * pass.stride..];
        for (x, target) in (0..pass.size.width).step_by(LANES).zip(target.as_chunks_mut().0) {
            let mut sum = _mm256_setzero_si256();
            if step == 1 {
                let first = bytes(row, x);
                let second = if x + HALF < pass.size.width {
                    bytes(row, x + HALF)
                } else {
                    first
                };
                let window = _mm256_set_m128i(second, first);
                for (&factors, &places) in factors.iter().zip(&places) {
                    let products = _mm256_maddubs_epi16(_mm256_shuffle_epi8(window, places), factors);
                    sum = _mm256_add_epi16(sum, products);
                }
            } else {
                for (pair, &factors) in factors.iter().enumerate() {
                    let one = bytes(row, 2 * pair * step + x);
                    let other = bytes(row, (2 * pair + 1) * step + x);
                    let window = _mm256_set_m128i(_mm_unpackhi_epi8(one, other), _mm_unpacklo_epi8(one, other));
                    sum = _mm256_add_epi16(sum, _mm256_maddubs_epi16(window, factors));
                }
            }
            store(target, _mm256_sub_epi16(sum, offset));
        }
    }
}

/// Of longer samples or of the results of another pass.
#[target_feature(enable = "avx2")]
pub fn filter_words<T: Word, const TAPS: usize>(input: &[T], taps: &[i16; TAPS], pass: Pass, target: &mut [i16]) {
    let mut factors = [_mm256_setzero_si256(); MOST_PAIRS];
    for (factors, &[one, other]) in factors.iter_mut().zip(taps.as_chunks::<2>().0) {
        *factors = _mm256_set1_epi32(i32::from(other) << 16 | i32::from(one as u16));
    }
    let factors = &factors[..TAPS / 2];
    let (step, offset) = (pass.step, _mm256_set1_epi32(pass.offset));
    let shift = _mm_cvtsi32_si128(pass.shift as i32);
    for (y, target) in target.as_chunks_mut::<PREDICTION_STRIDE>().0[..pass.size.height]
        .iter_mut()
        .enumerate()
    {
        let row = &input[y * pass.stride..];
        for (x, target) in (0..pass.size.width).step_by(LANES).zip(target.as_chunks_mut().0) {
            let (mut low, mut high) = (_mm256_setzero_si256(), _mm256_setzero_si256());
            for (pair, &factors) in factors.iter().enumerate() {
                let one = words(row, 2 * pair * step + x);
                let other = words(row, (2 * pair + 1) * step + x);
                low = _mm256_add_epi32(low, _mm256_madd_epi16(_mm256_unpacklo_epi16(one, other), factors));
                high = _mm256_add_epi32(high, _mm256_madd_epi16(_mm256_unpackhi_epi16(one, other), factors));
            }
            let finish = |sum| _mm256_sub_epi32(_mm256_sra_epi32(sum, shift), offset);
            store(target, _mm256_packs_epi32(finish(low), finish(high)));
        }
    }
}

#[target_feature(enable = "avx2")]
pub fn widen<S: Sample, L: Level>(samples: &[S], stride: usize, size: BlockSize, shift: u32, target: &mut [L]) {
    widen_rows(samples, stride, size, shift, target);
}
