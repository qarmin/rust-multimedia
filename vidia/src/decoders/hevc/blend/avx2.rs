//! Rounding of predictions to samples of 8 bits for processors with AVX2.

use std::arch::x86_64::{
    __m128i, __m256i, _mm_cvtsi32_si128, _mm_cvtsi128_si32, _mm_packus_epi16, _mm_srli_si128, _mm_storel_epi64,
    _mm_storeu_si128, _mm256_add_epi32, _mm256_adds_epi16, _mm256_castsi256_si128, _mm256_extracti128_si256,
    _mm256_loadu_si256, _mm256_madd_epi16, _mm256_packs_epi32, _mm256_set1_epi16, _mm256_set1_epi32, _mm256_sra_epi32,
    _mm256_srai_epi16, _mm256_unpackhi_epi16, _mm256_unpacklo_epi16,
};

use crate::decoders::hevc::interpolation::{BlockSize, PREDICTION_OFFSET, PREDICTION_STRIDE};

/// Samples of one step.
const LANES: usize = 16;
/// Of a prediction of 8 bit samples, and of the sum of two.
const SHIFT: i32 = 6;
const PAIR_SHIFT: i32 = SHIFT + 1;

type Row = [i16; PREDICTION_STRIDE];

#[inline]
#[target_feature(enable = "avx2")]
fn load(row: &Row, step: usize) -> __m256i {
    let values: &[i16; LANES] = &row.as_chunks().0[step];
    // SAFETY: the array has the size of the vector, and the load needs no alignment.
    unsafe { _mm256_loadu_si256(values.as_ptr().cast()) }
}

/// Writes as many samples as there is room for.
#[inline]
#[target_feature(enable = "avx2")]
fn store(target: &mut [u8], samples: __m128i) {
    if let Some(target) = target.first_chunk_mut::<LANES>() {
        // SAFETY: the array has the size of the vector, and the store needs no alignment.
        unsafe { _mm_storeu_si128(target.as_mut_ptr().cast(), samples) };
        return;
    }
    let (eights, target) = target.as_chunks_mut::<8>();
    let mut samples = samples;
    for eight in eights {
        // SAFETY: the array has the eight bytes that are written, which need no alignment.
        unsafe { _mm_storel_epi64(eight.as_mut_ptr().cast(), samples) };
        samples = _mm_srli_si128::<8>(samples);
    }
    let (fours, target) = target.as_chunks_mut::<4>();
    for four in fours {
        *four = _mm_cvtsi128_si32(samples).to_le_bytes();
        samples = _mm_srli_si128::<4>(samples);
    }
    for (to, from) in target.iter_mut().zip(_mm_cvtsi128_si32(samples).to_le_bytes()) {
        *to = from;
    }
}

#[inline]
#[target_feature(enable = "avx2")]
fn rounded<const BY: i32>(sum: __m256i, round: __m256i) -> __m128i {
    let values = _mm256_srai_epi16::<BY>(_mm256_adds_epi16(sum, round));
    _mm_packus_epi16(_mm256_castsi256_si128(values), _mm256_extracti128_si256::<1>(values))
}

#[target_feature(enable = "avx2")]
pub fn store_one(samples: &mut [u8], stride: usize, size: BlockSize, first: &[i16]) {
    let round = _mm256_set1_epi16((PREDICTION_OFFSET + (1 << (SHIFT - 1))) as i16);
    for (y, first) in first.as_chunks().0[..size.height].iter().enumerate() {
        let row = &mut samples[y * stride..][..size.width];
        for (step, target) in row.chunks_mut(LANES).enumerate() {
            store(target, rounded::<SHIFT>(load(first, step), round));
        }
    }
}

/// What the samples of two predictions are multiplied with, and what follows.
#[derive(Clone, Copy)]
pub struct Weighing {
    pub factors: [i32; 2],
    pub round: i32,
    pub shift: u32,
    pub offset: i32,
}

#[target_feature(enable = "avx2")]
pub fn store_weighted(
    samples: &mut [u8],
    stride: usize,
    size: BlockSize,
    [first, second]: [&[i16]; 2],
    weighing: Weighing,
) {
    let [one, other] = weighing.factors;
    let factors = _mm256_set1_epi32(other << 16 | one & 0xffff);
    let (round, offset) = (
        _mm256_set1_epi32(weighing.round),
        _mm256_set1_epi16(weighing.offset as i16),
    );
    let shift = _mm_cvtsi32_si128(weighing.shift as i32);
    let weighed = |pairs| _mm256_sra_epi32(_mm256_add_epi32(_mm256_madd_epi16(pairs, factors), round), shift);
    let rows = first.as_chunks().0[..size.height].iter().zip(second.as_chunks().0);
    for (y, (first, second)) in rows.enumerate() {
        let row = &mut samples[y * stride..][..size.width];
        for (step, target) in row.chunks_mut(LANES).enumerate() {
            let (first, second) = (load(first, step), load(second, step));
            let low = weighed(_mm256_unpacklo_epi16(first, second));
            let high = weighed(_mm256_unpackhi_epi16(first, second));
            store(target, rounded::<0>(_mm256_packs_epi32(low, high), offset));
        }
    }
}

#[target_feature(enable = "avx2")]
pub fn store_mean(samples: &mut [u8], stride: usize, size: BlockSize, first: &[i16], second: &[i16]) {
    let round = _mm256_set1_epi16((2 * PREDICTION_OFFSET + (1 << (PAIR_SHIFT - 1))) as i16);
    let rows = first.as_chunks().0[..size.height].iter().zip(second.as_chunks().0);
    for (y, (first, second)) in rows.enumerate() {
        let row = &mut samples[y * stride..][..size.width];
        for (step, target) in row.chunks_mut(LANES).enumerate() {
            let sum = _mm256_adds_epi16(load(first, step), load(second, step));
            store(target, rounded::<PAIR_SHIFT>(sum, round));
        }
    }
}
