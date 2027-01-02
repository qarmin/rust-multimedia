//! The filters of interpolation for processors with AVX2.

use std::arch::x86_64::{
    __m128i, __m256i, _mm_cvtsi32_si128, _mm_loadu_si128, _mm_packs_epi32, _mm_storeu_si128, _mm_unpackhi_epi8,
    _mm_unpacklo_epi8, _mm256_add_epi16, _mm256_add_epi32, _mm256_alignr_epi8, _mm256_castsi256_si128,
    _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_madd_epi16, _mm256_maddubs_epi16, _mm256_permute4x64_epi64,
    _mm256_set_m128i, _mm256_set1_epi16, _mm256_set1_epi32, _mm256_setzero_si256, _mm256_shuffle_epi8,
    _mm256_sra_epi32, _mm256_srli_si256, _mm256_storeu_si256, _mm256_sub_epi16, _mm256_sub_epi32,
    _mm256_unpacklo_epi16,
};

use super::{BlockSize, PREDICTION_STRIDE, Pass, widen_rows};
use crate::decoders::hevc::{
    format::{Level, Sample},
    scratch::LARGEST_BLOCK,
};

/// Results of one step.
const LANES: usize = 16;
const HALF: usize = LANES / 2;
/// Of the filter for luma.
const MOST_PAIRS: usize = 4;

/// Samples and results of a pass.
pub trait Word: Copy + Default {}

impl Word for i16 {}
/// Samples have at most 12 bits here.
impl Word for u16 {}

impl Word for u8 {}

/// Rows of a block with its margins, which a buffer of its own has to hold.
const MOST_ROWS: usize = LARGEST_BLOCK + 8;
const BUFFER_STRIDE: usize = LARGEST_BLOCK + 32;

/// Copies what a pass needs of an input into a larger one, because the vectors reach behind the end of the input. Only
/// blocks in the last rows and columns of a picture need it.
#[cold]
#[inline(never)]
fn buffered<T: Word, const TAPS: usize>(input: &[T], pass: Pass) -> ([T; MOST_ROWS * BUFFER_STRIDE], Pass) {
    let mut buffer = [T::default(); MOST_ROWS * BUFFER_STRIDE];
    let BlockSize { width, height } = pass.size;
    let (columns, rows, step) = if pass.step == 1 {
        (width + TAPS - 1, height, 1)
    } else {
        (width, height + TAPS - 1, BUFFER_STRIDE)
    };
    for (y, to) in buffer.chunks_mut(BUFFER_STRIDE).take(rows).enumerate() {
        to[..columns].copy_from_slice(&input[y * pass.stride..][..columns]);
    }
    let stride = BUFFER_STRIDE;
    (buffer, Pass { stride, step, ..pass })
}

/// Whether the vectors of a pass, which read `LANES` values from every eighth column on, stay inside of the input.
const fn is_inside<const TAPS: usize>(len: usize, pass: &Pass) -> bool {
    let BlockSize { width, height } = pass.size;
    let margin = if pass.step == 1 { 0 } else { (TAPS - 1) * pass.step };
    (height - 1) * pass.stride + margin + (width - 1) / HALF * HALF + LANES <= len
}

/// # Safety
/// `LANES` values have to be there from this place on.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn bytes(input: &[u8], place: usize) -> __m128i {
    debug_assert!(place + LANES <= input.len());
    // SAFETY: the caller promises that these 16 bytes are inside, and the load needs no alignment.
    unsafe { _mm_loadu_si128(input.as_ptr().add(place).cast()) }
}

/// # Safety
/// `LANES` values have to be there from this place on, and they need to have 16 bits.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn words<T: Word>(input: &[T], place: usize) -> __m256i {
    debug_assert!(place + LANES <= input.len() && size_of::<T>() == 2);
    // SAFETY: the caller promises that these 32 bytes are inside, and the load needs no alignment.
    unsafe { _mm256_loadu_si256(input.as_ptr().add(place).cast()) }
}

#[inline]
#[target_feature(enable = "avx2")]
fn store(target: &mut [i16; LANES], values: __m256i) {
    // SAFETY: the array has the size of the vector, and the store needs no alignment.
    unsafe { _mm256_storeu_si256(target.as_mut_ptr().cast(), values) }
}

#[inline]
#[target_feature(enable = "avx2")]
fn store_half(target: &mut [i16; HALF], values: __m128i) {
    // SAFETY: the array has the size of the vector, and the store needs no alignment.
    unsafe { _mm_storeu_si128(target.as_mut_ptr().cast(), values) }
}

/// `LENGTH` columns of a row of the results.
#[inline(always)]
fn columns<const LENGTH: usize>(target: &mut [[i16; PREDICTION_STRIDE]], (x, y): (usize, usize)) -> &mut [i16; LENGTH] {
    &mut target[y][x..].as_chunks_mut().0[0]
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
    if !is_inside::<TAPS>(samples.len(), &pass) {
        let (buffer, pass) = buffered::<_, TAPS>(samples, pass);
        return filter_bytes(&buffer, taps, pass, target);
    }
    let mut factors = [_mm256_setzero_si256(); MOST_PAIRS];
    for (factors, pair) in factors.iter_mut().zip(taps.as_chunks::<2>().0) {
        *factors = _mm256_set1_epi16(i16::from_le_bytes(pair.map(|tap| tap as u8)));
    }
    let target = &mut target.as_chunks_mut().0[..pass.size.height];
    // SAFETY: the input was just measured.
    unsafe {
        match (pass.step == 1, pass.size.width <= HALF) {
            (true, true) => bytes_across_narrow::<TAPS>(samples, &factors, pass, target),
            (true, false) => bytes_across::<TAPS>(samples, &factors, pass, target),
            (false, true) => bytes_down_narrow::<TAPS>(samples, &factors, pass, target),
            (false, false) => bytes_down::<TAPS>(samples, &factors, pass, target),
        }
    }
}

type Factors = [__m256i; MOST_PAIRS];
type Rows<'a> = &'a mut [[i16; PREDICTION_STRIDE]];

#[inline]
#[target_feature(enable = "avx2")]
fn sum_across<const TAPS: usize>(window: __m256i, factors: &Factors) -> __m256i {
    let mut sum = _mm256_setzero_si256();
    for (&factors, places) in factors.iter().zip(&PLACES).take(TAPS / 2) {
        // SAFETY: the array has the size of the vector, and the load needs no alignment.
        let places = unsafe { _mm256_loadu_si256(places.as_ptr().cast()) };
        sum = _mm256_add_epi16(sum, _mm256_maddubs_epi16(_mm256_shuffle_epi8(window, places), factors));
    }
    sum
}

/// # Safety
/// The input has to pass [`is_inside`], here and in the functions below.
#[target_feature(enable = "avx2")]
unsafe fn bytes_across<const TAPS: usize>(samples: &[u8], factors: &Factors, pass: Pass, target: Rows<'_>) {
    let offset = _mm256_set1_epi16(pass.offset as i16);
    let last = (pass.size.width - 1) / HALF * HALF;
    for (y, target) in target.iter_mut().enumerate() {
        let row = y * pass.stride;
        for (x, target) in (0..pass.size.width).step_by(LANES).zip(target.as_chunks_mut().0) {
            // SAFETY: both places are at most in the last group of columns.
            let window =
                unsafe { _mm256_set_m128i(bytes(samples, row + (x + HALF).min(last)), bytes(samples, row + x)) };
            store(target, _mm256_sub_epi16(sum_across::<TAPS>(window, factors), offset));
        }
    }
}

/// Two rows at once.
#[target_feature(enable = "avx2")]
unsafe fn bytes_across_narrow<const TAPS: usize>(samples: &[u8], factors: &Factors, pass: Pass, target: Rows<'_>) {
    let offset = _mm256_set1_epi16(pass.offset as i16);
    for (pair, target) in target.chunks_mut(2).enumerate() {
        let row = 2 * pair * pass.stride;
        let next = row + (target.len() - 1) * pass.stride;
        // SAFETY: these are rows of the block.
        let window = unsafe { _mm256_set_m128i(bytes(samples, next), bytes(samples, row)) };
        let sum = _mm256_sub_epi16(sum_across::<TAPS>(window, factors), offset);
        store_two(target, sum);
    }
}

/// The halves of a vector as the first columns of a row and of the next one, if there is one.
#[inline]
#[target_feature(enable = "avx2")]
fn store_two(target: Rows<'_>, values: __m256i) {
    store_half(columns(target, (0, 0)), _mm256_castsi256_si128(values));
    if target.len() > 1 {
        store_half(columns(target, (0, 1)), _mm256_extracti128_si256::<1>(values));
    }
}

/// Rows in pairs of neighbours stay in registers, because all but the last one are needed again for later results.
#[target_feature(enable = "avx2")]
unsafe fn bytes_down<const TAPS: usize>(samples: &[u8], factors: &Factors, pass: Pass, target: Rows<'_>) {
    let offset = _mm256_set1_epi16(pass.offset as i16);
    for x in (0..pass.size.width).step_by(LANES) {
        // SAFETY: all rows up to the last one of the margin are there.
        let row = |y: usize| unsafe { bytes(samples, y * pass.stride + x) };
        let mut last = row(0);
        let mut pairs = [_mm256_setzero_si256(); 2 * MOST_PAIRS - 1];
        for (y, pair) in pairs.iter_mut().enumerate().take(TAPS - 1).skip(1) {
            let next = row(y);
            *pair = _mm256_set_m128i(_mm_unpackhi_epi8(last, next), _mm_unpacklo_epi8(last, next));
            last = next;
        }
        for y in 0..target.len() {
            let next = row(y + TAPS - 1);
            pairs.copy_within(1..TAPS - 1, 0);
            pairs[TAPS - 2] = _mm256_set_m128i(_mm_unpackhi_epi8(last, next), _mm_unpacklo_epi8(last, next));
            last = next;
            let mut sum = _mm256_setzero_si256();
            for (pair, &factors) in factors.iter().enumerate().take(TAPS / 2) {
                sum = _mm256_add_epi16(sum, _mm256_maddubs_epi16(pairs[2 * pair], factors));
            }
            store(columns(target, (x, y)), _mm256_sub_epi16(sum, offset));
        }
    }
}

/// Two rows at once, for which the lower half of a vector has the pairs of the first one.
#[target_feature(enable = "avx2")]
unsafe fn bytes_down_narrow<const TAPS: usize>(samples: &[u8], factors: &Factors, pass: Pass, target: Rows<'_>) {
    let offset = _mm256_set1_epi16(pass.offset as i16);
    let end = pass.size.height + TAPS - 2;
    // SAFETY: no row behind the last one of the margin is read.
    let row = |y: usize| unsafe { bytes(samples, y.min(end) * pass.stride) };
    let mut last = row(0);
    let mut two_pairs = |y: usize| {
        let (next, over_next) = (row(y + 1), row(y + 2));
        let pairs = _mm256_set_m128i(_mm_unpacklo_epi8(next, over_next), _mm_unpacklo_epi8(last, next));
        last = over_next;
        pairs
    };
    let mut pairs = [_mm256_setzero_si256(); MOST_PAIRS];
    for (index, pair) in pairs.iter_mut().enumerate().take(TAPS / 2).skip(1) {
        *pair = two_pairs(2 * (index - 1));
    }
    for (index, target) in target.chunks_mut(2).enumerate() {
        pairs.copy_within(1..TAPS / 2, 0);
        pairs[TAPS / 2 - 1] = two_pairs(2 * index + TAPS - 2);
        let mut sum = _mm256_setzero_si256();
        for (&pair, &factors) in pairs.iter().zip(factors).take(TAPS / 2) {
            sum = _mm256_add_epi16(sum, _mm256_maddubs_epi16(pair, factors));
        }
        store_two(target, _mm256_sub_epi16(sum, offset));
    }
}

/// Of longer samples or of the results of another pass.
#[target_feature(enable = "avx2")]
pub fn filter_words<T: Word, const TAPS: usize>(input: &[T], taps: &[i16; TAPS], pass: Pass, target: &mut [i16]) {
    if !is_inside::<TAPS>(input.len(), &pass) {
        let (buffer, pass) = buffered::<_, TAPS>(input, pass);
        return filter_words(&buffer, taps, pass, target);
    }
    let mut factors = [_mm256_setzero_si256(); MOST_PAIRS];
    for (factors, &[one, other]) in factors.iter_mut().zip(taps.as_chunks::<2>().0) {
        *factors = _mm256_set1_epi32(i32::from(other) << 16 | i32::from(one as u16));
    }
    let target = &mut target.as_chunks_mut().0[..pass.size.height];
    // SAFETY: the input was just measured.
    unsafe {
        if pass.step == 1 {
            words_across::<T, TAPS>(input, &factors, pass, target);
        } else {
            words_down::<T, TAPS>(input, &factors, pass, target);
        }
    }
}

/// # Safety
/// The input has to pass [`is_inside`].
#[target_feature(enable = "avx2")]
unsafe fn words_across<T: Word, const TAPS: usize>(input: &[T], factors: &Factors, pass: Pass, target: Rows<'_>) {
    let (shift, offset) = (_mm_cvtsi32_si128(pass.shift as i32), _mm256_set1_epi32(pass.offset));
    for (y, target) in target.iter_mut().enumerate() {
        for (x, target) in (0..pass.size.width).step_by(HALF).zip(target.as_chunks_mut().0) {
            // SAFETY: 16 values are there from the first column of the last group on.
            let values = unsafe { words(input, y * pass.stride + x) };
            let mut sum = _mm256_setzero_si256();
            // four of the results in each half, where the samples for the first one begin at the lowest place
            let mut window = _mm256_permute4x64_epi64::<0b10_01_01_00>(values);
            let mut behind = _mm256_permute4x64_epi64::<0b11_11_11_10>(values);
            for &factors in factors.iter().take(TAPS / 2) {
                let pairs = _mm256_unpacklo_epi16(window, _mm256_alignr_epi8::<2>(behind, window));
                sum = _mm256_add_epi32(sum, _mm256_madd_epi16(pairs, factors));
                window = _mm256_alignr_epi8::<4>(behind, window);
                behind = _mm256_srli_si256::<4>(behind);
            }
            let sum = _mm256_sub_epi32(_mm256_sra_epi32(sum, shift), offset);
            store_half(
                target,
                _mm_packs_epi32(_mm256_castsi256_si128(sum), _mm256_extracti128_si256::<1>(sum)),
            );
        }
    }
}

/// Like [`bytes_down`], eight columns at once.
///
/// # Safety
/// The input has to pass [`is_inside`].
#[target_feature(enable = "avx2")]
unsafe fn words_down<T: Word, const TAPS: usize>(input: &[T], factors: &Factors, pass: Pass, target: Rows<'_>) {
    let (shift, offset) = (_mm_cvtsi32_si128(pass.shift as i32), _mm256_set1_epi32(pass.offset));
    for x in (0..pass.size.width).step_by(HALF) {
        // SAFETY: all rows up to the last one of the margin are there.
        let row = |y: usize| unsafe { _mm256_permute4x64_epi64::<0b01_01_00_00>(words(input, y * pass.stride + x)) };
        let mut last = row(0);
        let mut pairs = [_mm256_setzero_si256(); 2 * MOST_PAIRS - 1];
        for (y, pair) in pairs.iter_mut().enumerate().take(TAPS - 1).skip(1) {
            let next = row(y);
            *pair = _mm256_unpacklo_epi16(last, next);
            last = next;
        }
        for y in 0..target.len() {
            let next = row(y + TAPS - 1);
            pairs.copy_within(1..TAPS - 1, 0);
            pairs[TAPS - 2] = _mm256_unpacklo_epi16(last, next);
            last = next;
            let mut sum = _mm256_setzero_si256();
            for (pair, &factors) in factors.iter().enumerate().take(TAPS / 2) {
                sum = _mm256_add_epi32(sum, _mm256_madd_epi16(pairs[2 * pair], factors));
            }
            let sum = _mm256_sub_epi32(_mm256_sra_epi32(sum, shift), offset);
            let halves = (_mm256_castsi256_si128(sum), _mm256_extracti128_si256::<1>(sum));
            store_half(columns(target, (x, y)), _mm_packs_epi32(halves.0, halves.1));
        }
    }
}

#[target_feature(enable = "avx2")]
pub fn widen<S: Sample, L: Level>(samples: &[S], stride: usize, size: BlockSize, shift: u32, target: &mut [L]) {
    widen_rows(samples, stride, size, shift, target);
}
