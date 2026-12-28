//! The inverse transforms of 16 bit coefficients for processors with AVX2.

use std::arch::x86_64::{
    __m256i, _mm_cvtsi32_si128, _mm256_add_epi32, _mm256_madd_epi16, _mm256_packs_epi32, _mm256_set1_epi32,
    _mm256_setzero_si256, _mm256_sra_epi32, _mm256_sub_epi32, _mm256_unpackhi_epi16, _mm256_unpacklo_epi16,
};

use super::{Extent, FACTORS, MAX_SIDE};
use crate::decoders::common::simd::avx2::{LANES, load_row, store_turned};

/// Pairs of odd frequencies in the largest transform.
const MOST_PAIRS: usize = MAX_SIDE / 4;
const MOST_SAMPLES: usize = MAX_SIDE / 2;

const fn joined(first: i32, second: i32) -> i32 {
    (first & 0xFFFF) | second << 16
}

/// Factors of the frequencies `4 * pair + 1` and `4 * pair + 3` of the transforms with 4, 8, 16 and 32 samples, two in one number.
const fn odd_factors() -> [[[i32; MOST_SAMPLES]; MOST_PAIRS]; 4] {
    let mut table = [[[0; MOST_SAMPLES]; MOST_PAIRS]; 4];
    let mut size = 0;
    while size < 4 {
        let step = MAX_SIDE / (4 << size);
        let mut pair = 0;
        while pair < 1 << size {
            let mut sample = 0;
            while sample < 2 << size {
                table[size][pair][sample] = joined(
                    FACTORS[(4 * pair + 1) * step][sample],
                    FACTORS[(4 * pair + 3) * step][sample],
                );
                sample += 1;
            }
            pair += 1;
        }
        size += 1;
    }
    table
}

static ODD_FACTORS: [[[i32; MOST_SAMPLES]; MOST_PAIRS]; 4] = odd_factors();

/// Sums of products for the lower and the upper half of the lanes.
type Sums = [__m256i; 2];

#[target_feature(enable = "avx2")]
#[inline]
fn add(one: Sums, other: Sums) -> Sums {
    [_mm256_add_epi32(one[0], other[0]), _mm256_add_epi32(one[1], other[1])]
}

#[target_feature(enable = "avx2")]
#[inline]
fn subtract(one: Sums, other: Sums) -> Sums {
    [_mm256_sub_epi32(one[0], other[0]), _mm256_sub_epi32(one[1], other[1])]
}

#[target_feature(enable = "avx2")]
#[inline]
fn weighed(mixed: Sums, factors: i32) -> Sums {
    let factors = _mm256_set1_epi32(factors);
    [
        _mm256_madd_epi16(mixed[0], factors),
        _mm256_madd_epi16(mixed[1], factors),
    ]
}

#[target_feature(enable = "avx2")]
#[inline]
fn mixed(one: __m256i, other: __m256i) -> Sums {
    [_mm256_unpacklo_epi16(one, other), _mm256_unpackhi_epi16(one, other)]
}

#[target_feature(enable = "avx2")]
pub fn inverse(block: &mut [i16], log2_side: usize, extent: Extent, shifts: [u32; 2]) {
    match log2_side {
        2 => inverse_of::<4, 16>(block, extent, shifts),
        3 => inverse_of::<8, 64>(block, extent, shifts),
        4 => inverse_of::<16, 256>(block, extent, shifts),
        _ => inverse_of::<32, 1024>(block, extent, shifts),
    }
}

#[target_feature(enable = "avx2")]
#[inline]
fn inverse_of<const SIDE: usize, const AREA: usize>(block: &mut [i16], extent: Extent, shifts: [u32; 2]) {
    let mut turned = [0_i16; AREA];
    let mut samples = [_mm256_setzero_si256(); SIDE];
    for column in (0..extent.columns).step_by(LANES) {
        columns::<SIDE>(&block[column..], extent.rows, shifts[0], &mut samples);
        store_turned(&samples, column, &mut turned);
    }
    for column in (0..SIDE).step_by(LANES) {
        columns::<SIDE>(&turned[column..], extent.columns, shifts[1], &mut samples);
        store_turned(&samples, column, block);
    }
}

/// Transforms neighbouring columns, of which only the first `rows` rows are not zero.
#[target_feature(enable = "avx2")]
#[inline]
fn columns<const SIDE: usize>(input: &[i16], rows: usize, shift: u32, samples: &mut [__m256i; SIDE]) {
    let zero = _mm256_setzero_si256();
    let mut frequencies = [zero; SIDE];
    for (frequency, row) in frequencies.iter_mut().zip(input.chunks(SIDE)).take(rows) {
        *frequency = load_row::<SIDE>(row);
    }
    let mut sums = [[zero; 2]; SIDE];
    let first = mixed(frequencies[0], frequencies[SIDE / 2]);
    sums[0] = weighed(first, joined(FACTORS[0][0], FACTORS[MAX_SIDE / 2][0]));
    sums[1] = weighed(first, joined(FACTORS[0][0], FACTORS[MAX_SIDE / 2][1]));
    add_odd::<SIDE, 2>(&frequencies, rows, &mut sums);
    if SIDE > 4 {
        add_odd::<SIDE, 4>(&frequencies, rows, &mut sums);
    }
    if SIDE > 8 {
        add_odd::<SIDE, 8>(&frequencies, rows, &mut sums);
    }
    if SIDE > 16 {
        add_odd::<SIDE, 16>(&frequencies, rows, &mut sums);
    }
    let round = _mm256_set1_epi32(1 << (shift - 1));
    let shift = _mm_cvtsi32_si128(shift as i32);
    for (sample, &[lower, upper]) in samples.iter_mut().zip(&sums) {
        let lower = _mm256_sra_epi32(_mm256_add_epi32(lower, round), shift);
        let upper = _mm256_sra_epi32(_mm256_add_epi32(upper, round), shift);
        *sample = _mm256_packs_epi32(lower, upper);
    }
}

/// Makes the transform of twice as many samples from that of `HALF` samples, which are its even frequencies, and the odd frequencies.
#[target_feature(enable = "avx2")]
#[inline]
fn add_odd<const SIDE: usize, const HALF: usize>(frequencies: &[__m256i; SIDE], rows: usize, sums: &mut [Sums; SIDE]) {
    let zero = _mm256_setzero_si256();
    let step = SIDE / 2 / HALF;
    let mut pairs = [[zero; 2]; MOST_PAIRS];
    let mut count = 0;
    while count < HALF / 2 && (4 * count + 1) * step < rows {
        let (one, other) = ((4 * count + 1) * step, (4 * count + 3) * step);
        pairs[count] = mixed(frequencies[one], frequencies[other]);
        count += 1;
    }
    let factors = &ODD_FACTORS[HALF.trailing_zeros() as usize - 1];
    // the pairs above the last one are zero, so their number may be rounded up to one that is known in advance
    match count {
        0 => mirror_even::<SIDE, HALF>(sums),
        1 => mirror::<SIDE, HALF, 1>(&pairs, factors, sums),
        2 => mirror::<SIDE, HALF, 2>(&pairs, factors, sums),
        3 | 4 => mirror::<SIDE, HALF, 4>(&pairs, factors, sums),
        _ => mirror::<SIDE, HALF, 8>(&pairs, factors, sums),
    }
}

#[target_feature(enable = "avx2")]
#[inline]
fn mirror_even<const SIDE: usize, const HALF: usize>(sums: &mut [Sums; SIDE]) {
    for sample in 0..HALF {
        sums[2 * HALF - 1 - sample] = sums[sample];
    }
}

#[target_feature(enable = "avx2")]
#[inline]
fn mirror<const SIDE: usize, const HALF: usize, const PAIRS: usize>(
    pairs: &[Sums; MOST_PAIRS],
    factors: &[[i32; MOST_SAMPLES]; MOST_PAIRS],
    sums: &mut [Sums; SIDE],
) {
    for sample in 0..HALF {
        let mut odd = weighed(pairs[0], factors[0][sample]);
        for pair in 1..PAIRS {
            odd = add(odd, weighed(pairs[pair], factors[pair][sample]));
        }
        let even = sums[sample];
        sums[sample] = add(even, odd);
        sums[2 * HALF - 1 - sample] = subtract(even, odd);
    }
}
