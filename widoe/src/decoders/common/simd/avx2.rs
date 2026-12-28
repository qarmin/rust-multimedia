//! Loading, storing and turning blocks of 16 bit values. Callers have to be compiled for AVX2.

#![expect(clippy::many_single_char_names, reason = "rows of a block are all alike")]

use core::arch::x86_64::{
    __m128i, __m256i, _mm_cvtsi64_si128, _mm_cvtsi128_si64, _mm_loadu_si128, _mm_setzero_si128, _mm_storeu_si128,
    _mm_unpackhi_epi16, _mm_unpackhi_epi32, _mm_unpackhi_epi64, _mm_unpacklo_epi16, _mm_unpacklo_epi32,
    _mm_unpacklo_epi64, _mm256_castsi128_si256, _mm256_castsi256_si128, _mm256_loadu_si256, _mm256_permute2x128_si256,
    _mm256_storeu_si256, _mm256_unpackhi_epi16, _mm256_unpackhi_epi32, _mm256_unpackhi_epi64, _mm256_unpacklo_epi16,
    _mm256_unpacklo_epi32, _mm256_unpacklo_epi64,
};

#[target_feature(enable = "avx2")]
#[inline]
pub fn load_16(values: &[i16; 16]) -> __m256i {
    // SAFETY: the array has all the bytes that are read, at any alignment.
    unsafe { _mm256_loadu_si256(values.as_ptr().cast()) }
}

#[target_feature(enable = "avx2")]
#[inline]
pub fn store_16(values: __m256i, target: &mut [i16; 16]) {
    // SAFETY: the array has room for all the bytes that are written, at any alignment.
    unsafe { _mm256_storeu_si256(target.as_mut_ptr().cast(), values) }
}

#[target_feature(enable = "avx2")]
#[inline]
pub fn load_8(values: &[i16; 8]) -> __m128i {
    // SAFETY: the array has all the bytes that are read, at any alignment.
    unsafe { _mm_loadu_si128(values.as_ptr().cast()) }
}

#[target_feature(enable = "avx2")]
#[inline]
pub fn store_8(values: __m128i, target: &mut [i16; 8]) {
    // SAFETY: the array has room for all the bytes that are written, at any alignment.
    unsafe { _mm_storeu_si128(target.as_mut_ptr().cast(), values) }
}

#[target_feature(enable = "avx2")]
#[inline]
pub fn load_4(values: [i16; 4]) -> __m128i {
    let bytes = values.map(i16::to_le_bytes);
    _mm_cvtsi64_si128(i64::from_le_bytes(
        *bytes.as_flattened().first_chunk().unwrap_or(&[0; 8]),
    ))
}

#[target_feature(enable = "avx2")]
#[inline]
pub fn store_4(values: __m128i, target: &mut [i16; 4]) {
    let bytes = _mm_cvtsi128_si64(values).to_le_bytes();
    for (target, bytes) in target.iter_mut().zip(bytes.as_chunks().0) {
        *target = i16::from_le_bytes(*bytes);
    }
}

/// The columns of four rows: each result has two of them in both halves of the vector.
#[target_feature(enable = "avx2")]
#[inline]
fn turn_four(rows: &[__m256i; 4]) -> [__m256i; 4] {
    let [first, second, third, fourth] = *rows;
    let (upper_left, upper_right) = (
        _mm256_unpacklo_epi16(first, second),
        _mm256_unpackhi_epi16(first, second),
    );
    let (lower_left, lower_right) = (
        _mm256_unpacklo_epi16(third, fourth),
        _mm256_unpackhi_epi16(third, fourth),
    );
    [
        _mm256_unpacklo_epi32(upper_left, lower_left),
        _mm256_unpackhi_epi32(upper_left, lower_left),
        _mm256_unpacklo_epi32(upper_right, lower_right),
        _mm256_unpackhi_epi32(upper_right, lower_right),
    ]
}

/// The columns of eight rows, one in each half of a vector.
#[target_feature(enable = "avx2")]
#[inline]
fn turn_eight(upper: &[__m256i; 4], lower: &[__m256i; 4]) -> [__m256i; 8] {
    let ([a, b, c, d], [e, f, g, h]) = (turn_four(upper), turn_four(lower));
    [
        _mm256_unpacklo_epi64(a, e),
        _mm256_unpackhi_epi64(a, e),
        _mm256_unpacklo_epi64(b, f),
        _mm256_unpackhi_epi64(b, f),
        _mm256_unpacklo_epi64(c, g),
        _mm256_unpackhi_epi64(c, g),
        _mm256_unpacklo_epi64(d, h),
        _mm256_unpackhi_epi64(d, h),
    ]
}

/// Writes the rows of a block as the columns of the target, whose rows are `stride` apart.
#[target_feature(enable = "avx2")]
#[inline]
fn store_turned_16(rows: &[__m256i; 16], target: &mut [i16], stride: usize) {
    let [first, second, third, fourth] = rows.as_chunks::<4>().0 else {
        return;
    };
    let (upper, lower) = (turn_eight(first, second), turn_eight(third, fourth));
    let mut rows = target.chunks_mut(stride);
    let mut store = |row: __m256i| {
        if let Some(target) = rows.next().and_then(<[i16]>::first_chunk_mut) {
            store_16(row, target);
        }
    };
    for (&upper, &lower) in upper.iter().zip(&lower) {
        store(_mm256_permute2x128_si256::<0x20>(upper, lower));
    }
    for (&upper, &lower) in upper.iter().zip(&lower) {
        store(_mm256_permute2x128_si256::<0x31>(upper, lower));
    }
}

/// Turns the rows of a block into its columns.
#[target_feature(enable = "avx2")]
#[inline]
pub fn turn_8(rows: [__m128i; 8]) -> [__m128i; 8] {
    let [a, b, c, d, e, f, g, h] = rows;
    let (a, b) = (_mm_unpacklo_epi16(a, b), _mm_unpackhi_epi16(a, b));
    let (c, d) = (_mm_unpacklo_epi16(c, d), _mm_unpackhi_epi16(c, d));
    let (e, f) = (_mm_unpacklo_epi16(e, f), _mm_unpackhi_epi16(e, f));
    let (g, h) = (_mm_unpacklo_epi16(g, h), _mm_unpackhi_epi16(g, h));
    let (a, c) = (_mm_unpacklo_epi32(a, c), _mm_unpackhi_epi32(a, c));
    let (b, d) = (_mm_unpacklo_epi32(b, d), _mm_unpackhi_epi32(b, d));
    let (e, g) = (_mm_unpacklo_epi32(e, g), _mm_unpackhi_epi32(e, g));
    let (f, h) = (_mm_unpacklo_epi32(f, h), _mm_unpackhi_epi32(f, h));
    [
        _mm_unpacklo_epi64(a, e),
        _mm_unpackhi_epi64(a, e),
        _mm_unpacklo_epi64(c, g),
        _mm_unpackhi_epi64(c, g),
        _mm_unpacklo_epi64(b, f),
        _mm_unpackhi_epi64(b, f),
        _mm_unpacklo_epi64(d, h),
        _mm_unpackhi_epi64(d, h),
    ]
}

/// Only the first four values of every row count.
#[target_feature(enable = "avx2")]
#[inline]
pub fn turn_4(rows: [__m128i; 4]) -> [__m128i; 4] {
    let upper = _mm_unpacklo_epi16(rows[0], rows[1]);
    let lower = _mm_unpacklo_epi16(rows[2], rows[3]);
    let (left, right) = (_mm_unpacklo_epi32(upper, lower), _mm_unpackhi_epi32(upper, lower));
    [
        left,
        _mm_unpackhi_epi64(left, left),
        right,
        _mm_unpackhi_epi64(right, right),
    ]
}

/// Neighbouring columns of a square block that are worked on at once.
pub const LANES: usize = 16;

/// Loads the part of a row of a square block that starts at `values`, as much of it as fits.
#[target_feature(enable = "avx2")]
#[inline]
pub fn load_row<const SIDE: usize>(values: &[i16]) -> __m256i {
    match SIDE {
        4 => _mm256_castsi128_si256(load_4(values.first_chunk().copied().unwrap_or([0; 4]))),
        8 => _mm256_castsi128_si256(load_8(values.first_chunk().unwrap_or(&[0; 8]))),
        _ => load_16(values.first_chunk().unwrap_or(&[0; 16])),
    }
}

/// Stores rows with values for neighbouring columns from `column` on as columns with values for neighbouring rows.
#[target_feature(enable = "avx2")]
#[inline]
pub fn store_turned<const SIDE: usize>(rows: &[__m256i; SIDE], column: usize, target: &mut [i16]) {
    match SIDE {
        4 => {
            let mut narrow = [_mm_setzero_si128(); 4];
            for (narrow, &row) in narrow.iter_mut().zip(rows) {
                *narrow = _mm256_castsi256_si128(row);
            }
            let turned = turn_4(narrow);
            for (row, target) in turned.into_iter().zip(target.as_chunks_mut().0) {
                store_4(row, target);
            }
        }
        8 => {
            let mut narrow = [_mm_setzero_si128(); 8];
            for (narrow, &row) in narrow.iter_mut().zip(rows) {
                *narrow = _mm256_castsi256_si128(row);
            }
            let turned = turn_8(narrow);
            for (row, target) in turned.into_iter().zip(target.as_chunks_mut().0) {
                store_8(row, target);
            }
        }
        _ => {
            for (part, rows) in rows.as_chunks().0.iter().enumerate() {
                if let Some(target) = target.get_mut(column * SIDE + part * LANES..) {
                    store_turned_16(rows, target, SIDE);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[target_feature(enable = "avx2")]
    fn turned<const SIDE: usize>() -> Vec<i16> {
        let block: Vec<i16> = (0..(SIDE * SIDE) as i16).collect();
        let mut target = vec![0; SIDE * SIDE];
        for column in (0..SIDE).step_by(LANES) {
            let rows = std::array::from_fn(|row| load_row::<SIDE>(&block[row * SIDE + column..]));
            store_turned::<SIDE>(&rows, column, &mut target);
        }
        target
    }

    #[test]
    fn rows_become_columns() {
        if !super::super::has_avx2() {
            return;
        }
        // SAFETY: the processor was just asked for these features.
        let blocks = unsafe { [turned::<4>(), turned::<8>(), turned::<16>(), turned::<32>()] };
        for (block, side) in blocks.into_iter().zip([4, 8, 16, 32]) {
            for (index, value) in block.into_iter().enumerate() {
                assert_eq!(usize::from(value.unsigned_abs()), index % side * side + index / side);
            }
        }
    }
}
