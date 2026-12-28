//! The forward transforms for processors with AVX2.

use std::arch::x86_64::{
    __m256i, _mm_cvtsi32_si128, _mm256_add_epi32, _mm256_madd_epi16, _mm256_mullo_epi32, _mm256_packs_epi32,
    _mm256_set1_epi32, _mm256_setzero_si256, _mm256_sra_epi32, _mm256_sub_epi32, _mm256_subs_epi16,
    _mm256_unpackhi_epi16, _mm256_unpacklo_epi16,
};

use super::{FACTORS, LARGEST};
use crate::decoders::common::simd::avx2::{LANES, load_row, store_turned};

const HALF: usize = LARGEST / 2;
const MOST_PAIRS: usize = LARGEST / 4;

const fn joined(first: i32, second: i32) -> i32 {
    (first & 0xFFFF) | second << 16
}

/// Factors of the odd frequencies for pairs of differences, two in one number, for the transforms of 4, 8, 16 and 32 samples.
const fn odd_factors() -> [[[i32; MOST_PAIRS]; HALF]; 4] {
    let mut table = [[[0; MOST_PAIRS]; HALF]; 4];
    let mut size = 0;
    while size < 4 {
        let mut index = 0;
        while index < 2 << size {
            let factors = &FACTORS[(2 * index + 1) * (LARGEST / (4 << size))];
            let mut pair = 0;
            while pair < 1 << size {
                table[size][index][pair] = joined(factors[2 * pair], factors[2 * pair + 1]);
                pair += 1;
            }
            index += 1;
        }
        size += 1;
    }
    table
}

static ODD_FACTORS: [[[i32; MOST_PAIRS]; HALF]; 4] = odd_factors();

/// Sums for the lower and the upper half of the lanes.
type Sums = [__m256i; 2];

#[target_feature(enable = "avx2")]
#[inline]
fn mixed(one: __m256i, other: __m256i) -> Sums {
    [_mm256_unpacklo_epi16(one, other), _mm256_unpackhi_epi16(one, other)]
}

#[target_feature(enable = "avx2")]
pub fn forward(residual: &[i16], log2_side: usize, shifts: [u32; 2], output: &mut [i16]) {
    match log2_side {
        2 => forward_of::<4, 2, 1, 16>(residual, shifts, output),
        3 => forward_of::<8, 4, 2, 64>(residual, shifts, output),
        4 => forward_of::<16, 8, 4, 256>(residual, shifts, output),
        _ => forward_of::<32, 16, 8, 1024>(residual, shifts, output),
    }
}

#[target_feature(enable = "avx2")]
#[inline]
fn forward_of<const SIDE: usize, const HALF: usize, const PAIRS: usize, const AREA: usize>(
    residual: &[i16],
    shifts: [u32; 2],
    output: &mut [i16],
) {
    let mut turned = [0_i16; AREA];
    let mut frequencies = [_mm256_setzero_si256(); SIDE];
    for column in (0..SIDE).step_by(LANES) {
        columns::<SIDE, HALF, PAIRS>(&residual[column..], shifts[0], &mut frequencies);
        store_turned(&frequencies, column, &mut turned);
    }
    for column in (0..SIDE).step_by(LANES) {
        columns::<SIDE, HALF, PAIRS>(&turned[column..], shifts[1], &mut frequencies);
        store_turned(&frequencies, column, output);
    }
}

/// Transforms neighbouring columns.
#[target_feature(enable = "avx2")]
#[inline]
fn columns<const SIDE: usize, const HALF: usize, const PAIRS: usize>(
    input: &[i16],
    shift: u32,
    frequencies: &mut [__m256i; SIDE],
) {
    let zero = _mm256_setzero_si256();
    let round = _mm256_set1_epi32(1 << (shift - 1));
    let shift = _mm_cvtsi32_si128(shift as i32);
    let rounded = |sums: Sums| {
        _mm256_packs_epi32(
            _mm256_sra_epi32(_mm256_add_epi32(sums[0], round), shift),
            _mm256_sra_epi32(_mm256_add_epi32(sums[1], round), shift),
        )
    };
    let mut rows = [zero; SIDE];
    for (to, row) in rows.iter_mut().zip(input.chunks(SIDE)) {
        *to = load_row::<SIDE>(row);
    }
    let ones = _mm256_set1_epi32(joined(1, 1));
    let mut differences = [zero; HALF];
    let mut sums = [[zero; 2]; HALF];
    for sample in 0..HALF {
        let (one, other) = (rows[sample], rows[SIDE - 1 - sample]);
        // only the largest contrasts there are leave 16 bits, and those may be coded badly
        differences[sample] = _mm256_subs_epi16(one, other);
        sums[sample] = mixed(one, other).map(|pairs| _mm256_madd_epi16(pairs, ones));
    }
    let mut pairs = [[zero; 2]; PAIRS];
    for pair in 0..PAIRS {
        pairs[pair] = mixed(differences[2 * pair], differences[2 * pair + 1]);
    }
    let factors = &ODD_FACTORS[PAIRS.trailing_zeros() as usize];
    for index in 0..HALF {
        let mut sum = [zero; 2];
        for pair in 0..PAIRS {
            let factors = _mm256_set1_epi32(factors[index][pair]);
            sum[0] = _mm256_add_epi32(sum[0], _mm256_madd_epi16(pairs[pair][0], factors));
            sum[1] = _mm256_add_epi32(sum[1], _mm256_madd_epi16(pairs[pair][1], factors));
        }
        frequencies[2 * index + 1] = rounded(sum);
    }
    // the even frequencies are a transform of the sums, which need more than 16 bits
    let mut half = HALF;
    while half > 1 {
        half /= 2;
        let step = SIDE / 2 / half;
        let mut differences = [[zero; 2]; MOST_PAIRS];
        for sample in 0..half {
            let (one, other) = (sums[sample], sums[2 * half - 1 - sample]);
            for part in 0..2 {
                differences[sample][part] = _mm256_sub_epi32(one[part], other[part]);
                sums[sample][part] = _mm256_add_epi32(one[part], other[part]);
            }
        }
        for frequency in (step..SIDE).step_by(2 * step) {
            let factors = &FACTORS[frequency * (LARGEST / SIDE)];
            let mut sum = [zero; 2];
            for (differences, &factor) in differences[..half].iter().zip(factors) {
                let factor = _mm256_set1_epi32(factor);
                sum[0] = _mm256_add_epi32(sum[0], _mm256_mullo_epi32(differences[0], factor));
                sum[1] = _mm256_add_epi32(sum[1], _mm256_mullo_epi32(differences[1], factor));
            }
            frequencies[frequency] = rounded(sum);
        }
    }
    let factor = _mm256_set1_epi32(FACTORS[0][0]);
    frequencies[0] = rounded(sums[0].map(|sum| _mm256_mullo_epi32(sum, factor)));
}
