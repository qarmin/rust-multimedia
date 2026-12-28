//! Choosing a symbol and adapting its probabilities eight at a time, equivalent to the loops in `decode_symbol_adapt` of `rav1d::msac`. Every x86-64 processor has SSE2.

use core::arch::x86_64::{
    __m128i, _mm_add_epi16, _mm_and_si128, _mm_andnot_si128, _mm_cmpeq_epi16, _mm_cvtsi32_si128, _mm_loadl_epi64,
    _mm_loadu_si128, _mm_movemask_epi8, _mm_mulhi_epu16, _mm_or_si128, _mm_packs_epi16, _mm_set1_epi16,
    _mm_setzero_si128, _mm_slli_epi16, _mm_srl_epi16, _mm_srli_epi16, _mm_storel_epi64, _mm_storeu_si128,
    _mm_sub_epi16, _mm_subs_epu16,
};

const LANES: usize = 8;
/// Enough for 16 probabilities.
const MAX_VECTORS: usize = 2;

type Vectors = [__m128i; MAX_VECTORS];

const fn vectors<const N: usize>() -> usize {
    N.div_ceil(LANES)
}

#[inline(always)]
fn load<const N: usize>(values: &[u16; N]) -> Vectors {
    const { assert!(N == 4 || N == LANES || N == 2 * LANES) };
    // SAFETY: SSE2 is always there, and `values` has as many numbers as are read.
    unsafe {
        let start = values.as_ptr();
        match N {
            4 => [_mm_loadl_epi64(start.cast()), _mm_setzero_si128()],
            LANES => [_mm_loadu_si128(start.cast()), _mm_setzero_si128()],
            _ => [_mm_loadu_si128(start.cast()), _mm_loadu_si128(start.add(LANES).cast())],
        }
    }
}

#[inline(always)]
fn store<const N: usize>(vectors: Vectors, values: &mut [u16; N]) {
    const { assert!(N == 4 || N == LANES || N == 2 * LANES) };
    // SAFETY: SSE2 is always there, and `values` has room for as many numbers as are written.
    unsafe {
        let start = values.as_mut_ptr();
        if N == 4 {
            return _mm_storel_epi64(start.cast(), vectors[0]);
        }
        _mm_storeu_si128(start.cast(), vectors[0]);
        if N > LANES {
            _mm_storeu_si128(start.add(LANES).cast(), vectors[1]);
        }
    }
}

/// What is known of a symbol after it was chosen.
pub(crate) struct Choice {
    pub(crate) symbol: usize,
    /// The limits of its range, the higher one first.
    pub(crate) range: [u32; 2],
    /// All bits are set for the thresholds that the value stays below.
    below: Vectors,
}

/// Finds the symbol for a value in a range, from the probabilities and what is added to each of them, which is zero
/// for those that do not count.
#[inline(always)]
pub(crate) fn choose<const N: usize>(cdf: &[u16; N], min_probs: &[u16; N], value: u16, range: u32) -> Choice {
    // the threshold of a symbol comes behind that of the one before, zero behind the last one
    let mut limits = [0_u16; 2 * LANES + 1];
    limits[0] = range as u16;
    let (probabilities, min_probs) = (load(cdf), load(min_probs));
    let mut below = load(&[0; N]);
    // SAFETY: SSE2 is always there.
    let mask = unsafe {
        let zero = _mm_setzero_si128();
        let (scale, value) = (_mm_set1_epi16((range >> 8 << 8) as i16), _mm_set1_epi16(value as i16));
        for index in 0..vectors::<N>() {
            let scaled = _mm_slli_epi16::<7>(_mm_srli_epi16::<6>(probabilities[index]));
            let threshold = _mm_add_epi16(_mm_mulhi_epu16(scaled, scale), min_probs[index]);
            let is_unused = _mm_cmpeq_epi16(min_probs[index], zero);
            let threshold = _mm_andnot_si128(is_unused, threshold);
            let is_not_below = _mm_cmpeq_epi16(_mm_subs_epu16(threshold, value), zero);
            below[index] = _mm_cmpeq_epi16(is_not_below, zero);
            if let Some(limits) = limits[1 + index * LANES..].first_chunk_mut::<LANES>() {
                _mm_storeu_si128(limits.as_mut_ptr().cast(), threshold);
            }
        }
        _mm_movemask_epi8(_mm_packs_epi16(below[0], below[1]))
    };
    // thresholds never rise, so that the first one that is not above the value ends the row of ones; the bit behind them
    // spares the case without any
    let symbol = (!mask | 1 << (2 * LANES)).trailing_zeros() as usize % N;
    Choice {
        symbol,
        range: [limits[symbol].into(), limits[symbol + 1].into()],
        below,
    }
}

/// Raises the probabilities in front of the symbol and lowers the others.
#[inline(always)]
pub(crate) fn adapt<const N: usize>(cdf: &mut [u16; N], min_probs: &[u16; N], choice: &Choice, rate: u16) {
    let (mut probabilities, min_probs) = (load(cdf), load(min_probs));
    // SAFETY: SSE2 is always there.
    unsafe {
        let rate = _mm_cvtsi32_si128(rate.into());
        let one = _mm_set1_epi16(i16::MIN);
        for index in 0..vectors::<N>() {
            let (old, below) = (probabilities[index], choice.below[index]);
            let raise = _mm_srl_epi16(_mm_sub_epi16(one, old), rate);
            let lower = _mm_sub_epi16(_mm_setzero_si128(), _mm_srl_epi16(old, rate));
            let change = _mm_or_si128(_mm_and_si128(below, raise), _mm_andnot_si128(below, lower));
            let is_unused = _mm_cmpeq_epi16(min_probs[index], _mm_setzero_si128());
            probabilities[index] = _mm_add_epi16(old, _mm_andnot_si128(is_unused, change));
        }
    }
    store(probabilities, cdf);
}
