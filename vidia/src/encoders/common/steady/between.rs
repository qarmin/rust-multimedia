//! Blocks at places between the samples of a plane.

use super::{EIGHTHS, PART, Sample};

pub const TAPS: usize = 6;
/// Samples that the filter needs in front of a position.
pub const BEFORE: usize = 2;
const FILTER_SHIFT: u32 = 6;
/// A sinc under a window, in sixty-fourths.
const FILTERS: [[i8; TAPS]; EIGHTHS as usize] = [
    [0, 0, 64, 0, 0, 0],
    [1, -5, 61, 9, -2, 0],
    [2, -8, 54, 20, -5, 1],
    [2, -9, 44, 33, -8, 2],
    [2, -9, 39, 39, -9, 2],
    [2, -8, 33, 44, -9, 2],
    [1, -5, 20, 54, -8, 2],
    [0, -2, 9, 61, -5, 1],
];
/// Rows of the largest block with those that the filter needs around it.
const LINES: usize = PART + TAPS - 1;

/// A square block, whose values are samples or a little beyond them.
pub type Square<const SIDE: usize> = [[i16; SIDE]; SIDE];

/// Samples with the distance of their rows. They begin with those that the filter needs in front of a block and above it.
#[derive(Clone, Copy)]
pub struct Around<'a, S> {
    pub samples: &'a [S],
    pub stride: usize,
}

/// The block at so many eighths of a sample to the right and down.
#[inline(always)]
pub fn between<S: Sample, const SIDE: usize>(
    around: Around<'_, S>,
    [across, down]: [usize; 2],
    out: &mut Square<SIDE>,
) {
    const ROUND: i32 = 1 << (2 * FILTER_SHIFT - 1);
    let mut lines = [[0; SIDE]; LINES];
    let needed = if down == 0 {
        BEFORE..BEFORE + SIDE
    } else {
        0..SIDE + TAPS - 1
    };
    for row in needed {
        let samples = &around.samples[row * around.stride..][..SIDE + TAPS - 1];
        for (tap, factor) in FILTERS[across].into_iter().enumerate() {
            for (out, &sample) in lines[row].iter_mut().zip(&samples[tap..]) {
                *out += i32::from(factor) * sample.into();
            }
        }
    }
    for (row, out) in out.iter_mut().enumerate() {
        let mut sums = [ROUND; SIDE];
        if down == 0 {
            for (sum, &sample) in sums.iter_mut().zip(&lines[row + BEFORE]) {
                *sum += sample << FILTER_SHIFT;
            }
        } else {
            for (line, factor) in lines[row..].iter().zip(FILTERS[down]) {
                for (sum, &sample) in sums.iter_mut().zip(line) {
                    *sum += i32::from(factor) * sample;
                }
            }
        }
        *out = sums.map(|sum| (sum >> (2 * FILTER_SHIFT)) as i16);
    }
}

#[cfg(target_arch = "x86_64")]
pub mod avx2 {
    use std::arch::x86_64::{
        __m128i, __m256i, _mm_loadl_epi64, _mm_loadu_si32, _mm_packs_epi32, _mm_storel_epi64, _mm_storeu_si128,
        _mm_unpackhi_epi16, _mm_unpacklo_epi8, _mm_unpacklo_epi16, _mm256_add_epi16, _mm256_add_epi32,
        _mm256_castsi256_si128, _mm256_extracti128_si256, _mm256_madd_epi16, _mm256_maddubs_epi16, _mm256_set_m128i,
        _mm256_set1_epi16, _mm256_set1_epi32, _mm256_setzero_si256, _mm256_srai_epi16, _mm256_srai_epi32,
    };

    use super::{Around, BEFORE, FILTER_SHIFT, FILTERS, LINES, Square, TAPS};

    const PAIRS: usize = TAPS / 2;

    /// Neighbouring taps, repeated over a register.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn byte_pairs(phase: usize) -> [__m256i; PAIRS] {
        let filter = &FILTERS[phase];
        [0, 2, 4].map(|tap| _mm256_set1_epi16(i16::from_le_bytes([filter[tap] as u8, filter[tap + 1] as u8])))
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    fn word_pairs(phase: usize) -> [__m256i; PAIRS] {
        let filter = &FILTERS[phase];
        [0, 2, 4].map(|tap| {
            let [low, high] = [filter[tap], filter[tap + 1]].map(|factor| i16::from(factor).to_le_bytes());
            _mm256_set1_epi32(i32::from_le_bytes([low[0], low[1], high[0], high[1]]))
        })
    }

    /// Rows of samples filtered along the row, not scaled back. The filters are such that this fits into 16 bits.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn rows_across<const SIDE: usize>(
        around: Around<'_, u8>,
        phase: usize,
        lines: &mut [__m128i; LINES + 1],
        rows: std::ops::Range<usize>,
    ) {
        let needed = SIDE + TAPS - 1;
        assert!((SIDE == 4 || SIDE == 8) && rows.end <= LINES);
        assert!(
            around.samples.len() >= (rows.end - 1) * around.stride + needed,
            "a block of samples is too short"
        );
        let factors = byte_pairs(phase);
        let last = rows.end - 1;
        for row in rows.step_by(2) {
            let pairs = |row: usize, tap: usize| {
                let load = |tap: usize| {
                    let at = row * around.stride + tap;
                    // SAFETY: the row is one of those whose length was checked, and `SIDE` samples from each tap on belong to it
                    unsafe {
                        let from = around.samples.as_ptr().add(at);
                        if SIDE == 8 {
                            _mm_loadl_epi64(from.cast())
                        } else {
                            _mm_loadu_si32(from.cast())
                        }
                    }
                };
                _mm_unpacklo_epi8(load(tap), load(tap + 1))
            };
            // an odd number of rows ends with one that is filtered twice
            let below = (row + 1).min(last);
            let mut sum = _mm256_setzero_si256();
            for (tap, factor) in [0, 2, 4].into_iter().zip(factors) {
                let both = _mm256_set_m128i(pairs(below, tap), pairs(row, tap));
                sum = _mm256_add_epi16(sum, _mm256_maddubs_epi16(both, factor));
            }
            lines[row] = _mm256_castsi256_si128(sum);
            lines[row + 1] = _mm256_extracti128_si256::<1>(sum);
        }
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    fn store<const SIDE: usize>(row: __m128i, out: &mut [i16; SIDE]) {
        // SAFETY: `out` has room for as many values as are stored, four or eight
        unsafe {
            if SIDE == 8 {
                _mm_storeu_si128(out.as_mut_ptr().cast(), row);
            } else {
                _mm_storel_epi64(out.as_mut_ptr().cast(), row);
            }
        }
    }

    /// The same as [`between`](super::between) for bytes and sides of four or eight.
    #[inline]
    #[target_feature(enable = "avx2")]
    pub fn between<const SIDE: usize>(around: Around<'_, u8>, [across, down]: [usize; 2], out: &mut Square<SIDE>) {
        let mut lines = [_mm256_castsi256_si128(_mm256_setzero_si256()); LINES + 1];
        if down == 0 {
            rows_across::<SIDE>(around, across, &mut lines, BEFORE..BEFORE + SIDE);
            let half = _mm256_set1_epi16(1 << (FILTER_SHIFT - 1));
            for ([first, second], [above, below]) in out.as_chunks_mut().0.iter_mut().zip(lines[BEFORE..].as_chunks().0)
            {
                let sum = _mm256_add_epi16(_mm256_set_m128i(*below, *above), half);
                let rounded = _mm256_srai_epi16::<{ FILTER_SHIFT as i32 }>(sum);
                store(_mm256_castsi256_si128(rounded), first);
                store(_mm256_extracti128_si256::<1>(rounded), second);
            }
            return;
        }
        rows_across::<SIDE>(around, across, &mut lines, 0..SIDE + TAPS - 1);
        let factors = word_pairs(down);
        let pair = |row: usize| {
            let (above, below) = (lines[row], lines[row + 1]);
            _mm256_set_m128i(_mm_unpackhi_epi16(above, below), _mm_unpacklo_epi16(above, below))
        };
        let round = _mm256_set1_epi32(1 << (2 * FILTER_SHIFT - 1));
        for (row, out) in out.iter_mut().enumerate() {
            let mut sum = round;
            for (tap, factor) in [0, 2, 4].into_iter().zip(factors) {
                sum = _mm256_add_epi32(sum, _mm256_madd_epi16(pair(row + tap), factor));
            }
            let rounded = _mm256_srai_epi32::<{ 2 * FILTER_SHIFT as i32 }>(sum);
            let words = _mm_packs_epi32(_mm256_castsi256_si128(rounded), _mm256_extracti128_si256::<1>(rounded));
            store(words, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_arch = "x86_64")]
    fn same_for<const SIDE: usize>(samples: &[u8], stride: usize) {
        for phases in (0..64).map(|both| [both % 8, both / 8]) {
            let around = Around { samples, stride };
            let mut expected = [[0; SIDE]; SIDE];
            between(around, phases, &mut expected);
            let mut found = [[0; SIDE]; SIDE];
            // SAFETY: the test only comes here on processors with AVX2
            unsafe { avx2::between(around, phases, &mut found) };
            assert_eq!(found, expected, "{phases:?}");
        }
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn avx2_gives_the_same() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }
        let mut state = 7_u32;
        for round in 0..20 {
            let samples: Vec<u8> = (0..12 * 20 + LINES)
                .map(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    // the first rounds have only the extremes, which make the largest sums
                    if round < 10 {
                        if state >> 31 == 0 { 0 } else { 255 }
                    } else {
                        (state >> 24) as u8
                    }
                })
                .collect();
            same_for::<8>(&samples, 20);
            same_for::<4>(&samples[..8 * 20 + 9], 20);
        }
    }

    #[test]
    fn whole_places_are_the_samples_and_flat_areas_stay_flat() {
        let samples: Vec<u8> = (0..LINES * LINES).map(|sample| (sample * 7) as u8).collect();
        let mut out = [[0; PART]; PART];
        between(
            Around {
                samples: &samples,
                stride: LINES,
            },
            [0, 0],
            &mut out,
        );
        for (y, row) in out.iter().enumerate() {
            for (x, &value) in row.iter().enumerate() {
                assert_eq!(value, i16::from(samples[(y + BEFORE) * LINES + x + BEFORE]));
            }
        }
        for phases in (0..64).map(|both| [both % 8, both / 8]) {
            between(
                Around {
                    samples: &[1000_u16; LINES * LINES],
                    stride: LINES,
                },
                phases,
                &mut out,
            );
            assert_eq!(out, [[1000; PART]; PART]);
        }
    }
}
