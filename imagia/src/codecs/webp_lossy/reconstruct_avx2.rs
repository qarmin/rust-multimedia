//! The inverse DCT of four blocks at once in 16-bit lanes, added to their pixels.

use core::arch::x86_64::{
    __m256i, _mm_loadl_epi64, _mm_loadu_si128, _mm_packs_epi32, _mm_storeh_pd, _mm_storel_epi64, _mm_unpacklo_epi64,
    _mm256_add_epi16, _mm256_castsi256_si128, _mm256_cmpgt_epi16, _mm256_cvtepu8_epi16,
    _mm256_extracti128_si256, _mm256_max_epi16, _mm256_min_epi16, _mm256_movemask_epi8, _mm256_mulhi_epi16,
    _mm256_or_si256, _mm256_packus_epi16, _mm256_set_m128i, _mm256_set1_epi16, _mm256_shufflehi_epi16,
    _mm256_shufflelo_epi16, _mm256_srai_epi16, _mm256_sub_epi16, _mm256_unpackhi_epi16, _mm256_unpackhi_epi32,
    _mm256_unpackhi_epi64, _mm256_unpacklo_epi16, _mm256_unpacklo_epi32, _mm256_unpacklo_epi64, _mm_castsi128_pd,
};

use super::{
    reader::BLOCK_LEN,
    reconstruct::STRIDE,
    transform_sse2::{K1, K2, MAX_COEFFICIENT},
};

/// The blocks of two pairs, the second one `second` pixels behind the first. `false`, and nothing changes, when a coefficient is too big for
/// 16-bit lanes.
#[target_feature(enable = "avx2")]
pub(super) fn add_blocks(
    area: &mut [u8],
    second: usize,
    blocks: [&[i32; BLOCK_LEN]; 4],
    is_detailed: bool,
) -> bool {
    let rows = if is_detailed {
        let rows = [
            load_row(blocks, 0),
            load_row(blocks, 1),
            load_row(blocks, 2),
            load_row(blocks, 3),
        ];
        let [a, b, c, d] = rows;
        let high = _mm256_max_epi16(_mm256_max_epi16(a, b), _mm256_max_epi16(c, d));
        let low = _mm256_min_epi16(_mm256_min_epi16(a, b), _mm256_min_epi16(c, d));
        if !is_small(high, low) {
            return false;
        }
        let [first, b, c, d] = transpose(butterfly(rows));
        let [a, b, c, d] = butterfly([_mm256_add_epi16(first, _mm256_set1_epi16(4)), b, c, d]);
        transpose([
            _mm256_srai_epi16::<3>(a),
            _mm256_srai_epi16::<3>(b),
            _mm256_srai_epi16::<3>(c),
            _mm256_srai_epi16::<3>(d),
        ])
    } else {
        let row = load_row(blocks, 0);
        if !is_small(row, row) {
            return false;
        }
        let flat = _mm256_srai_epi16::<3>(_mm256_add_epi16(row, _mm256_set1_epi16(4)));
        [_mm256_shufflehi_epi16::<0>(_mm256_shufflelo_epi16::<0>(flat)); 4]
    };
    add_rows(area, second, [rows[0], rows[1]]);
    add_rows(&mut area[2 * STRIDE..], second, [rows[2], rows[3]]);
    true
}

/// Adds two rows of residuals to the pixels of two rows.
#[inline]
#[target_feature(enable = "avx2")]
fn add_rows(area: &mut [u8], second: usize, residuals: [__m256i; 2]) {
    let area = &mut area[..STRIDE + second + 8];
    let pixels = area.as_mut_ptr();
    // SAFETY: every access is 8 bytes at a place up to `STRIDE + second`, all in `area`.
    unsafe {
        let load = |at: usize| {
            let pair = [
                _mm_loadl_epi64(pixels.add(at).cast()),
                _mm_loadl_epi64(pixels.add(at + second).cast()),
            ];
            _mm256_cvtepu8_epi16(_mm_unpacklo_epi64(pair[0], pair[1]))
        };
        // a residual is within +-4096 here, so that no sum leaves the lanes
        let sums = [
            _mm256_add_epi16(load(0), residuals[0]),
            _mm256_add_epi16(load(STRIDE), residuals[1]),
        ];
        let packed = _mm256_packus_epi16(sums[0], sums[1]);
        for (half, at) in [(_mm256_castsi256_si128(packed), 0), (_mm256_extracti128_si256::<1>(packed), second)] {
            _mm_storel_epi64(pixels.add(at).cast(), half);
            _mm_storeh_pd(pixels.add(at + STRIDE).cast(), _mm_castsi128_pd(half));
        }
    }
}

/// Row `y` of the four blocks; what does not fit the lanes comes out as their largest value.
#[inline]
#[target_feature(enable = "avx2")]
fn load_row([a, b, c, d]: [&[i32; BLOCK_LEN]; 4], y: usize) -> __m256i {
    let load = |block: &[i32; BLOCK_LEN]| {
        let row = &block[4 * y..4 * y + 4];
        // SAFETY: an unaligned load of the 4 values of `row`.
        unsafe { _mm_loadu_si128(row.as_ptr().cast()) }
    };
    _mm256_set_m128i(_mm_packs_epi32(load(c), load(d)), _mm_packs_epi32(load(a), load(b)))
}

#[inline]
#[target_feature(enable = "avx2")]
fn is_small(high: __m256i, low: __m256i) -> bool {
    let out_of_range = _mm256_or_si256(
        _mm256_cmpgt_epi16(high, _mm256_set1_epi16(MAX_COEFFICIENT)),
        _mm256_cmpgt_epi16(_mm256_set1_epi16(-MAX_COEFFICIENT), low),
    );
    _mm256_movemask_epi8(out_of_range) == 0
}

/// One pass of the transform, as in `transform_sse2.rs`.
#[inline]
#[target_feature(enable = "avx2")]
fn butterfly([x0, x1, x2, x3]: [__m256i; 4]) -> [__m256i; 4] {
    let (k1, k2) = (_mm256_set1_epi16(K1), _mm256_set1_epi16(K2));
    let a = _mm256_add_epi16(x0, x2);
    let b = _mm256_sub_epi16(x0, x2);
    let c = _mm256_add_epi16(
        _mm256_sub_epi16(_mm256_mulhi_epi16(x1, k2), _mm256_mulhi_epi16(x3, k1)),
        _mm256_sub_epi16(x1, x3),
    );
    let d = _mm256_add_epi16(
        _mm256_add_epi16(_mm256_mulhi_epi16(x1, k1), _mm256_mulhi_epi16(x3, k2)),
        _mm256_add_epi16(x1, x3),
    );
    [
        _mm256_add_epi16(a, d),
        _mm256_add_epi16(b, c),
        _mm256_sub_epi16(b, c),
        _mm256_sub_epi16(a, d),
    ]
}

/// The rows of four blocks, one in each 64-bit part, to their columns.
#[inline]
#[target_feature(enable = "avx2")]
fn transpose([r0, r1, r2, r3]: [__m256i; 4]) -> [__m256i; 4] {
    let (first01, first23) = (_mm256_unpacklo_epi16(r0, r1), _mm256_unpacklo_epi16(r2, r3));
    let (second01, second23) = (_mm256_unpackhi_epi16(r0, r1), _mm256_unpackhi_epi16(r2, r3));
    let (first_low, first_high) = (
        _mm256_unpacklo_epi32(first01, first23),
        _mm256_unpackhi_epi32(first01, first23),
    );
    let (second_low, second_high) = (
        _mm256_unpacklo_epi32(second01, second23),
        _mm256_unpackhi_epi32(second01, second23),
    );
    [
        _mm256_unpacklo_epi64(first_low, second_low),
        _mm256_unpackhi_epi64(first_low, second_low),
        _mm256_unpacklo_epi64(first_high, second_high),
        _mm256_unpackhi_epi64(first_high, second_high),
    ]
}
