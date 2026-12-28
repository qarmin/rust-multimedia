//! Interpolation of samples of 8 bits for processors with AVX2. All blocks are filtered in rows of 16 samples, of which
//! narrow ones keep the first.

use std::arch::x86_64::{
    __m128i, __m256i, _mm_add_epi16, _mm_avg_epu8, _mm_loadl_epi64, _mm_loadu_si128, _mm_maddubs_epi16,
    _mm_packus_epi16, _mm_set1_epi16, _mm_setzero_si128, _mm_srli_epi16, _mm_storeu_si128, _mm_unpacklo_epi8,
    _mm256_add_epi16, _mm256_add_epi32, _mm256_castsi256_si128, _mm256_cvtepu8_epi16, _mm256_extracti128_si256,
    _mm256_madd_epi16, _mm256_packs_epi32, _mm256_set1_epi16, _mm256_set1_epi32, _mm256_setzero_si256,
    _mm256_slli_epi16, _mm256_srai_epi16, _mm256_srai_epi32, _mm256_sub_epi16, _mm256_unpackhi_epi16,
    _mm256_unpacklo_epi16,
};

use super::{BEFORE, Half, LARGEST, STRIDE};

const LANES: usize = 16;

type Row = [u8; STRIDE];
type Block = [__m128i; LANES];

#[target_feature(enable = "avx2")]
#[inline]
fn load<const AT: usize>(row: &Row) -> __m128i {
    let bytes: &[u8] = &row[AT..AT + LANES];
    // SAFETY: the slice has all the bytes that are read, at any alignment.
    unsafe { _mm_loadu_si128(bytes.as_ptr().cast()) }
}

#[target_feature(enable = "avx2")]
#[inline]
fn widened<const AT: usize>(row: &Row) -> __m256i {
    _mm256_cvtepu8_epi16(load::<AT>(row))
}

/// The filter with the factors 1, -5, 20, 20, -5 and 1. All sums fit into 16 bits.
#[target_feature(enable = "avx2")]
#[inline]
fn six_taps(taps: [__m256i; 6]) -> __m256i {
    let inner = _mm256_add_epi16(taps[2], taps[3]);
    let near = _mm256_add_epi16(taps[1], taps[4]);
    // a fifth of both
    let fifth = _mm256_sub_epi16(_mm256_slli_epi16::<2>(inner), near);
    let weighed = _mm256_add_epi16(fifth, _mm256_slli_epi16::<2>(fifth));
    _mm256_add_epi16(weighed, _mm256_add_epi16(taps[0], taps[5]))
}

#[target_feature(enable = "avx2")]
#[inline]
fn beside_sums(row: &Row) -> __m256i {
    six_taps([
        widened::<0>(row),
        widened::<1>(row),
        widened::<2>(row),
        widened::<3>(row),
        widened::<4>(row),
        widened::<5>(row),
    ])
}

#[target_feature(enable = "avx2")]
#[inline]
fn narrowed(values: __m256i) -> __m128i {
    _mm_packus_epi16(_mm256_castsi256_si128(values), _mm256_extracti128_si256::<1>(values))
}

#[target_feature(enable = "avx2")]
#[inline]
fn rounded(sums: __m256i) -> __m128i {
    narrowed(_mm256_srai_epi16::<5>(_mm256_add_epi16(sums, _mm256_set1_epi16(16))))
}

#[target_feature(enable = "avx2")]
#[inline]
fn beside(rows: &[Row], height: usize) -> Block {
    let mut block = [_mm_setzero_si128(); LANES];
    for (to, row) in block.iter_mut().zip(rows).take(height) {
        *to = rounded(beside_sums(row));
    }
    block
}

#[target_feature(enable = "avx2")]
#[inline]
fn below<const AT: usize>(rows: &[Row], height: usize) -> Block {
    let mut block = [_mm_setzero_si128(); LANES];
    let Some((first, rows)) = rows.split_first_chunk::<5>() else {
        return block;
    };
    let mut taps = [_mm256_setzero_si256(); 6];
    for (tap, row) in taps.iter_mut().zip(first) {
        *tap = widened::<AT>(row);
    }
    for (to, row) in block.iter_mut().zip(rows).take(height) {
        taps[5] = widened::<AT>(row);
        *to = rounded(six_taps(taps));
        taps = [taps[1], taps[2], taps[3], taps[4], taps[5], taps[5]];
    }
    block
}

#[target_feature(enable = "avx2")]
#[inline]
fn middle(rows: &[Row], height: usize) -> Block {
    const NEAR: i32 = -5;
    const INNER: i32 = 20;
    const ROUND: i32 = 512;
    let mut sums = [_mm256_setzero_si256(); LARGEST];
    for (sums, row) in sums.iter_mut().zip(rows).take(height + 5) {
        *sums = beside_sums(row);
    }
    let one = _mm256_set1_epi16(1);
    let factors = [
        _mm256_set1_epi32(NEAR << 16 | 1),
        _mm256_set1_epi32(ROUND << 16 | INNER),
    ];
    let mut block = [_mm_setzero_si128(); LANES];
    for (to, sums) in block.iter_mut().zip(sums.array_windows::<6>()).take(height) {
        let outer = _mm256_add_epi16(sums[0], sums[5]);
        let near = _mm256_add_epi16(sums[1], sums[4]);
        let inner = _mm256_add_epi16(sums[2], sums[3]);
        let low = _mm256_add_epi32(
            _mm256_madd_epi16(_mm256_unpacklo_epi16(outer, near), factors[0]),
            _mm256_madd_epi16(_mm256_unpacklo_epi16(inner, one), factors[1]),
        );
        let high = _mm256_add_epi32(
            _mm256_madd_epi16(_mm256_unpackhi_epi16(outer, near), factors[0]),
            _mm256_madd_epi16(_mm256_unpackhi_epi16(inner, one), factors[1]),
        );
        let values = _mm256_packs_epi32(_mm256_srai_epi32::<10>(low), _mm256_srai_epi32::<10>(high));
        *to = narrowed(values);
    }
    block
}

#[target_feature(enable = "avx2")]
#[inline]
fn whole<const AT: usize>(rows: &[Row], height: usize) -> Block {
    let mut block = [_mm_setzero_si128(); LANES];
    for (to, row) in block.iter_mut().zip(rows).take(height) {
        *to = load::<AT>(row);
    }
    block
}

#[target_feature(enable = "avx2")]
#[inline]
fn samples(rows: &[Row], kind: Half, height: usize) -> Block {
    const NEXT: usize = BEFORE + 1;
    match kind {
        Half::Beside { below } => beside(&rows[BEFORE + below..], height),
        Half::Below { beside: 0 } => below::<BEFORE>(rows, height),
        Half::Below { .. } => below::<NEXT>(rows, height),
        Half::Middle => middle(rows, height),
        Half::Whole { beside: 0, below } => whole::<BEFORE>(&rows[BEFORE + below..], height),
        Half::Whole { below, .. } => whole::<NEXT>(&rows[BEFORE + below..], height),
    }
}

#[target_feature(enable = "avx2")]
#[inline]
fn store<const W: usize>(row: __m128i, target: &mut [u8]) {
    let mut bytes = [0; LANES];
    // SAFETY: the array has room for all the bytes that are written, at any alignment.
    unsafe { _mm_storeu_si128(bytes.as_mut_ptr().cast(), row) };
    if let (Some(to), Some(from)) = (target.first_chunk_mut::<W>(), bytes.first_chunk::<W>()) {
        *to = *from;
    }
}

#[target_feature(enable = "avx2")]
#[inline]
fn store_block<const W: usize>(block: &Block, target: &mut [u8], stride: usize, height: usize) {
    for (&row, target) in block.iter().zip(target.chunks_mut(stride)).take(height) {
        store::<W>(row, target);
    }
}

/// The samples of one kind, or the average of those of two.
#[target_feature(enable = "avx2")]
pub(super) fn luma(
    rows: &[Row],
    (first, second): (Half, Option<Half>),
    target: &mut [u8],
    stride: usize,
    (width, height): (usize, usize),
) {
    let mut block = samples(rows, first, height);
    if let Some(second) = second {
        for (row, other) in block.iter_mut().zip(samples(rows, second, height)).take(height) {
            *row = _mm_avg_epu8(*row, other);
        }
    }
    match width {
        16 => store_block::<16>(&block, target, stride, height),
        8 => store_block::<8>(&block, target, stride, height),
        _ => store_block::<4>(&block, target, stride, height),
    }
}

/// Every sample of a row with the one to the right of it.
#[target_feature(enable = "avx2")]
#[inline]
fn pairs(row: &Row) -> __m128i {
    let half = |bytes: &[u8; LANES / 2]| {
        // SAFETY: the array has the eight bytes that are read, at any alignment.
        unsafe { _mm_loadl_epi64(bytes.as_ptr().cast()) }
    };
    let (Some(left), Some(right)) = (row.first_chunk(), row[1..].first_chunk()) else {
        return _mm_setzero_si128();
    };
    _mm_unpacklo_epi8(half(left), half(right))
}

#[target_feature(enable = "avx2")]
#[inline]
fn chroma_rows<const W: usize>(rows: &[Row], [x, y]: [i16; 2], target: &mut [u8], stride: usize, height: usize) {
    let factors = |y: i16| _mm_set1_epi16(((x * y) << 8) | ((8 - x) * y));
    let (upper_factors, lower_factors, round) = (factors(8 - y), factors(y), _mm_set1_epi16(32));
    let Some((first, rows)) = rows.split_first() else {
        return;
    };
    let mut upper = pairs(first);
    for (row, target) in rows.iter().zip(target.chunks_mut(stride)).take(height) {
        let lower = pairs(row);
        let sums = _mm_add_epi16(
            _mm_maddubs_epi16(upper, upper_factors),
            _mm_maddubs_epi16(lower, lower_factors),
        );
        let values = _mm_srli_epi16::<6>(_mm_add_epi16(sums, round));
        store::<W>(_mm_packus_epi16(values, values), target);
        upper = lower;
    }
}

#[target_feature(enable = "avx2")]
pub(super) fn chroma(
    rows: &[Row],
    fraction: [i16; 2],
    target: &mut [u8],
    stride: usize,
    (width, height): (usize, usize),
) {
    match width {
        8 => chroma_rows::<8>(rows, fraction, target, stride, height),
        4 => chroma_rows::<4>(rows, fraction, target, stride, height),
        _ => chroma_rows::<2>(rows, fraction, target, stride, height),
    }
}
