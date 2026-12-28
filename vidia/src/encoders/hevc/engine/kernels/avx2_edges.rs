//! Statistics of the edges of the sample adaptive filter for processors with AVX2.

use std::arch::x86_64::{
    __m256i, _mm_add_epi64, _mm_cvtsi128_si64, _mm_unpackhi_epi64, _mm256_add_epi8, _mm256_add_epi64, _mm256_and_si256,
    _mm256_castsi256_si128, _mm256_cmpeq_epi8, _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_max_epu8,
    _mm256_min_epu8, _mm256_sad_epu8, _mm256_set1_epi8, _mm256_setzero_si256, _mm256_sub_epi8, _mm256_sub_epi64,
};

use crate::encoders::hevc::engine::sao::{CATEGORIES, EdgeTallies};

const LANES: usize = 32;
/// The sums of the signs of both differences for the categories 1 to 4.
const SIGN_SUMS: [i8; CATEGORIES] = [-2, -1, 1, 2];

/// The samples from `at` on. The end of a row is filled with samples like their neighbours, which are in no category.
#[target_feature(enable = "avx2")]
#[inline]
fn load(row: &[u8], at: usize) -> __m256i {
    let rest = &row[at..];
    let mut end = [0; LANES];
    let samples = rest.first_chunk::<LANES>().unwrap_or_else(|| {
        end[..rest.len()].copy_from_slice(rest);
        &end
    });
    // SAFETY: the array has as many bytes as are read, and no alignment is asked for.
    unsafe { _mm256_loadu_si256(samples.as_ptr().cast()) }
}

#[target_feature(enable = "avx2")]
#[inline]
fn total(sums: __m256i) -> i64 {
    let half = _mm_add_epi64(_mm256_castsi256_si128(sums), _mm256_extracti128_si256::<1>(sums));
    _mm_cvtsi128_si64(_mm_add_epi64(half, _mm_unpackhi_epi64(half, half)))
}

/// Minus the sign of the difference to a neighbour.
#[target_feature(enable = "avx2")]
#[inline]
fn against(here: __m256i, neighbour: __m256i) -> __m256i {
    let is_not_below = _mm256_cmpeq_epi8(_mm256_max_epu8(here, neighbour), here);
    let is_not_above = _mm256_cmpeq_epi8(_mm256_min_epu8(here, neighbour), here);
    _mm256_sub_epi8(is_not_above, is_not_below)
}

#[target_feature(enable = "avx2")]
#[inline]
fn total_where(samples: __m256i, mask: __m256i) -> __m256i {
    _mm256_sad_epu8(_mm256_and_si256(samples, mask), _mm256_setzero_si256())
}

#[target_feature(enable = "avx2")]
pub fn add_edges(source: &[u8], [before, here, after]: [&[u8]; 3], tallies: &mut EdgeTallies) {
    let zero = _mm256_setzero_si256();
    let one = _mm256_set1_epi8(1);
    let mut counts = [zero; CATEGORIES];
    let mut sums = [zero; CATEGORIES];
    for at in (0..source.len()).step_by(LANES) {
        let (source, here) = (load(source, at), load(here, at));
        let (before, after) = (load(before, at), load(after, at));
        let signs = _mm256_add_epi8(against(here, before), against(here, after));
        for ((counts, sums), wanted) in counts.iter_mut().zip(&mut sums).zip(SIGN_SUMS) {
            let is_wanted = _mm256_cmpeq_epi8(signs, _mm256_set1_epi8(wanted));
            *counts = _mm256_add_epi64(*counts, total_where(one, is_wanted));
            *sums = _mm256_add_epi64(*sums, total_where(source, is_wanted));
            *sums = _mm256_sub_epi64(*sums, total_where(here, is_wanted));
        }
    }
    for ((tally, counts), sums) in tallies.iter_mut().zip(counts).zip(sums) {
        tally.count += total(counts);
        tally.sum += total(sums);
    }
}

#[cfg(test)]
mod tests {
    use crate::encoders::hevc::engine::{
        kernels,
        sao::{EdgeTallies, add_edges_portable},
    };

    #[test]
    fn all_processors_count_the_same() {
        let mut state = 1_u32;
        let mut random = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            [0, 255, 128, 129, (state >> 16) as u8][(state >> 26) as usize % 5]
        };
        let rows: [Vec<u8>; 4] = std::array::from_fn(|_| (0..64).map(|_| random()).collect());
        for width in [1, 15, 31, 32, 62, 63, 64] {
            let [source, before, here, after] = rows.each_ref().map(|row| &row[..width]);
            let (mut found, mut expected) = (EdgeTallies::default(), EdgeTallies::default());
            kernels::add_edges(source, [before, here, after], &mut found);
            add_edges_portable(source, [before, here, after], &mut expected);
            assert_eq!(found, expected);
        }
    }
}
