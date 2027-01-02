//! The forward transform of two blocks at once, each in its own half of the registers.

use core::arch::x86_64::*;

/// # Safety
/// The processor needs AVX2.
#[target_feature(enable = "avx2")]
pub(super) fn dct4x4_pair(blocks: &mut [[i32; 16]; 2]) {
    let (first, second) = (blocks[0].as_ptr().cast::<__m128i>(), blocks[1].as_ptr().cast::<__m128i>());
    // SAFETY: a block has four rows of four values.
    let rows: [__m256i; 4] = core::array::from_fn(|row| unsafe {
        _mm256_inserti128_si256::<1>(
            _mm256_castsi128_si256(_mm_loadu_si128(first.add(row))),
            _mm_loadu_si128(second.add(row)),
        )
    });

    // the values stay within 16 bits up to the products, so a pair of them is multiplied and added in one step
    let [r0, r1, r2, r3] = transposed(rows);
    let a = _mm256_slli_epi32::<3>(_mm256_add_epi32(r0, r3));
    let b = _mm256_slli_epi32::<3>(_mm256_add_epi32(r1, r2));
    let c = _mm256_slli_epi32::<3>(_mm256_sub_epi32(r1, r2));
    let d = _mm256_slli_epi32::<3>(_mm256_sub_epi32(r0, r3));
    let pairs = paired(c, d);
    let rows = transposed([
        _mm256_add_epi32(a, b),
        _mm256_srai_epi32::<12>(_mm256_add_epi32(
            _mm256_madd_epi16(pairs, factors(2217, 5352)),
            _mm256_set1_epi32(14500),
        )),
        _mm256_sub_epi32(a, b),
        _mm256_srai_epi32::<12>(_mm256_add_epi32(
            _mm256_madd_epi16(pairs, factors(-5352, 2217)),
            _mm256_set1_epi32(7500),
        )),
    ]);

    let [r0, r1, r2, r3] = rows;
    let (a, b) = (_mm256_add_epi32(r0, r3), _mm256_add_epi32(r1, r2));
    let (c, d) = (_mm256_sub_epi32(r1, r2), _mm256_sub_epi32(r0, r3));
    let pairs = paired(c, d);
    let seven = _mm256_set1_epi32(7);
    let has_d = _mm256_add_epi32(
        _mm256_cmpeq_epi32(d, _mm256_setzero_si256()),
        _mm256_set1_epi32(1),
    );
    let out = [
        _mm256_srai_epi32::<4>(_mm256_add_epi32(_mm256_add_epi32(a, b), seven)),
        _mm256_add_epi32(
            _mm256_srai_epi32::<16>(_mm256_add_epi32(
                _mm256_madd_epi16(pairs, factors(2217, 5352)),
                _mm256_set1_epi32(12000),
            )),
            has_d,
        ),
        _mm256_srai_epi32::<4>(_mm256_add_epi32(_mm256_sub_epi32(a, b), seven)),
        _mm256_srai_epi32::<16>(_mm256_add_epi32(
            _mm256_madd_epi16(pairs, factors(-5352, 2217)),
            _mm256_set1_epi32(51000),
        )),
    ];
    let (first, second) = (
        blocks[0].as_mut_ptr().cast::<__m128i>(),
        blocks[1].as_mut_ptr().cast::<__m128i>(),
    );
    for (row, values) in out.into_iter().enumerate() {
        // SAFETY: as above.
        unsafe {
            _mm_storeu_si128(first.add(row), _mm256_castsi256_si128(values));
            _mm_storeu_si128(second.add(row), _mm256_extracti128_si256::<1>(values));
        }
    }
}

/// The low halves of `c` and `d` as neighbours.
#[inline]
#[target_feature(enable = "avx2")]
fn paired(c: __m256i, d: __m256i) -> __m256i {
    _mm256_blend_epi16::<0b1010_1010>(c, _mm256_slli_epi32::<16>(d))
}

/// The factors of both halves of a pair.
#[inline]
#[target_feature(enable = "avx2")]
fn factors(c: i16, d: i16) -> __m256i {
    _mm256_unpacklo_epi16(_mm256_set1_epi16(c), _mm256_set1_epi16(d))
}

#[inline]
#[target_feature(enable = "avx2")]
fn transposed([r0, r1, r2, r3]: [__m256i; 4]) -> [__m256i; 4] {
    let (a, b) = (_mm256_unpacklo_epi32(r0, r1), _mm256_unpackhi_epi32(r0, r1));
    let (c, d) = (_mm256_unpacklo_epi32(r2, r3), _mm256_unpackhi_epi32(r2, r3));
    [
        _mm256_unpacklo_epi64(a, c),
        _mm256_unpackhi_epi64(a, c),
        _mm256_unpacklo_epi64(b, d),
        _mm256_unpackhi_epi64(b, d),
    ]
}
