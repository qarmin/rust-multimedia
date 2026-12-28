//! AVX2 versions of the two passes of the Wiener loop restoration filter, equivalent to `rav1d::looprestoration::wiener_rust`.

use core::arch::x86_64::{
    __m128i, __m256i, _mm_cvtsi32_si128, _mm256_add_epi32, _mm256_loadu_si256, _mm256_madd_epi16, _mm256_min_epu16,
    _mm256_packus_epi32, _mm256_set1_epi16, _mm256_set1_epi32, _mm256_setzero_si256, _mm256_sra_epi32,
    _mm256_storeu_si256, _mm256_unpackhi_epi16, _mm256_unpacklo_epi16,
};

const LANES: usize = 16;

/// The 7 filter taps of one pass; for the horizontal pass of 8-bit pictures the caller adds 128 to the centre tap.
#[derive(Clone, Copy)]
pub(crate) struct Taps {
    pub taps: [i32; 7],
}

impl Taps {
    /// Pairs of taps for [`_mm256_madd_epi16`], the last one with zero.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn pairs(&self) -> [__m256i; 4] {
        let taps = self.taps;
        let pair = |low: i32, high: i32| _mm256_set1_epi32(high << 16 | low & 0xFFFF);
        [
            pair(taps[0], taps[1]),
            pair(taps[2], taps[3]),
            pair(taps[4], taps[5]),
            pair(taps[6], 0),
        ]
    }
}

/// Loads 16 samples from `start` on, missing ones read as zero.
#[inline]
#[target_feature(enable = "avx2")]
fn load(row: &[u16], start: usize) -> __m256i {
    let row = row.get(start..).unwrap_or_default();
    let mut padded = [0; LANES];
    let samples = if let Some(samples) = row.first_chunk::<LANES>() {
        samples
    } else {
        for (padded, &sample) in padded.iter_mut().zip(row) {
            *padded = sample;
        }
        &padded
    };
    // SAFETY: `samples` holds exactly 32 readable bytes.
    unsafe { _mm256_loadu_si256(samples.as_ptr().cast::<__m256i>()) }
}

#[inline]
#[target_feature(enable = "avx2")]
fn store(out: &mut [u16], start: usize, samples: __m256i) {
    let out = out.get_mut(start..).unwrap_or_default();
    let mut lanes = [0; LANES];
    let is_whole = out.len() >= LANES;
    let target = out.first_chunk_mut::<LANES>().unwrap_or(&mut lanes);
    // SAFETY: `target` holds exactly 32 writable bytes.
    unsafe { _mm256_storeu_si256(target.as_mut_ptr().cast::<__m256i>(), samples) };
    if !is_whole {
        for (out, lane) in out.iter_mut().zip(lanes) {
            *out = lane;
        }
    }
}

/// How sums become samples.
#[derive(Clone, Copy)]
struct Scale {
    /// Added to every sum, the rounding included.
    base: __m256i,
    bits: __m128i,
    /// At most 16 bits.
    max: __m256i,
}

impl Scale {
    #[inline]
    #[target_feature(enable = "avx2")]
    fn new(offset: i32, bits: i32, max: i32) -> Self {
        Self {
            base: _mm256_set1_epi32(offset + (1 << (bits - 1))),
            bits: _mm_cvtsi32_si128(bits),
            max: _mm256_set1_epi16(max as i16),
        }
    }
}

/// Weighs seven vectors of samples, which have at most 15 bits, and clips the results from 0 to the largest sample.
#[inline]
#[target_feature(enable = "avx2")]
fn weigh(samples: [__m256i; 7], taps: &[__m256i; 4], scale: Scale) -> __m256i {
    let pairs = [
        (samples[0], samples[1]),
        (samples[2], samples[3]),
        (samples[4], samples[5]),
        (samples[6], _mm256_setzero_si256()),
    ];
    let (mut low, mut high) = (scale.base, scale.base);
    for ((first, second), &taps) in pairs.into_iter().zip(taps) {
        low = _mm256_add_epi32(low, _mm256_madd_epi16(_mm256_unpacklo_epi16(first, second), taps));
        high = _mm256_add_epi32(high, _mm256_madd_epi16(_mm256_unpackhi_epi16(first, second), taps));
    }
    let [low, high] = [low, high].map(|sum| _mm256_sra_epi32(sum, scale.bits));
    _mm256_min_epu16(_mm256_packus_epi32(low, high), scale.max)
}

/// Horizontal pass: `out[i]` for `i < w` from `src[i..i + 7]`. May write up to 15 samples behind them.
///
/// # Safety
///
/// The CPU must support AVX2.
#[target_feature(enable = "avx2")]
pub(crate) unsafe fn horizontal(src: &[u16], out: &mut [u16], w: usize, taps: &Taps, bitdepth: i32) {
    let round_bits = 3 + i32::from(bitdepth == 12) * 2;
    let clip_max = (1 << (bitdepth + 1 + 7 - round_bits)) - 1;
    let scale = Scale::new(1 << (bitdepth + 6), round_bits, clip_max);
    let taps = taps.pairs();
    for start in (0..w).step_by(LANES) {
        let samples = [
            load(src, start),
            load(src, start + 1),
            load(src, start + 2),
            load(src, start + 3),
            load(src, start + 4),
            load(src, start + 5),
            load(src, start + 6),
        ];
        store(out, start, weigh(samples, &taps, scale));
    }
}

/// Vertical pass: `out[i]` for `i < w` from the 7 rows of the horizontal output. May write up to 15 samples behind them.
///
/// # Safety
///
/// The CPU must support AVX2.
#[target_feature(enable = "avx2")]
pub(crate) unsafe fn vertical(rows: [&[u16]; 7], out: &mut [u16], w: usize, taps: &Taps, bitdepth: i32, max: i32) {
    let round_bits = 11 - i32::from(bitdepth == 12) * 2;
    let scale = Scale::new(-(1 << (bitdepth + round_bits - 1)), round_bits, max);
    let taps = taps.pairs();
    for start in (0..w).step_by(LANES) {
        let samples = [
            load(rows[0], start),
            load(rows[1], start),
            load(rows[2], start),
            load(rows[3], start),
            load(rows[4], start),
            load(rows[5], start),
            load(rows[6], start),
        ];
        store(out, start, weigh(samples, &taps, scale));
    }
}

#[cfg(test)]
pub(crate) mod reference {

    pub(crate) fn horizontal(src: &[u16], out: &mut [u16], w: usize, taps: &[i32; 7], bitdepth: i32) {
        let round_bits = 3 + i32::from(bitdepth == 12) * 2;
        let clip_limit = 1 << (bitdepth + 1 + 7 - round_bits);
        for i in 0..w {
            let mut sum = 1 << (bitdepth + 6);
            for k in 0..7 {
                sum += i32::from(src.get(i + k).copied().unwrap_or(0)) * taps[k];
            }
            out[i] = ((sum + (1 << (round_bits - 1))) >> round_bits).clamp(0, clip_limit - 1) as u16;
        }
    }

    pub(crate) fn vertical(rows: [&[u16]; 7], out: &mut [u16], w: usize, taps: &[i32; 7], bitdepth: i32, max: i32) {
        let round_bits = 11 - i32::from(bitdepth == 12) * 2;
        let offset = 1 << (bitdepth + round_bits - 1);
        for i in 0..w {
            let mut sum = -offset;
            for k in 0..7 {
                sum += i32::from(rows[k].get(i).copied().unwrap_or(0)) * taps[k];
            }
            out[i] = ((sum + (1 << (round_bits - 1))) >> round_bits).clamp(0, max) as u16;
        }
    }
}

/// Differential check of both passes against the scalar reference, driven by arbitrary bytes; panics on a mismatch.
#[cfg(test)]
pub(crate) fn check_against_reference(data: &[u8]) {
    if !is_x86_feature_detected!("avx2") {
        return;
    }
    let mut bytes = data.iter().copied().cycle();
    let mut next = move || bytes.next().unwrap_or(0);
    let bitdepth = [8, 10, 12][usize::from(next() % 3)];
    let w = usize::from(next()) % 100 + 1;
    let mut taps = [0i32; 7];
    for t in &mut taps {
        *t = i32::from(next() as i8);
    }
    let taps_wrapper = Taps { taps };
    let max = (1i32 << bitdepth) - 1;

    let src_len = w + 6 + usize::from(next() % 9);
    let src: Vec<u16> = (0..src_len)
        .map(|_| ((u32::from(next()) << 8 | u32::from(next())) & ((1 << bitdepth) - 1)) as u16)
        .collect();
    let (mut got, mut want) = (vec![0u16; w], vec![0u16; w]);
    // SAFETY: AVX2 support was checked above.
    unsafe { horizontal(&src, &mut got, w, &taps_wrapper, bitdepth) };
    reference::horizontal(&src, &mut want, w, &taps, bitdepth);
    assert_eq!(got, want, "horizontal w {w} depth {bitdepth}");

    let rows_data: Vec<Vec<u16>> = (0..7)
        .map(|_| {
            (0..w + usize::from(next() % 9))
                .map(|_| ((u32::from(next()) << 8 | u32::from(next())) & 0x7fff) as u16)
                .collect()
        })
        .collect();
    let rows = [0, 1, 2, 3, 4, 5, 6].map(|i| rows_data[i].as_slice());
    // SAFETY: AVX2 support was checked above.
    unsafe { vertical(rows, &mut got, w, &taps_wrapper, bitdepth, max) };
    reference::vertical(rows, &mut want, w, &taps, bitdepth, max);
    assert_eq!(got, want, "vertical w {w} depth {bitdepth}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avx2_passes_match_the_scalar_reference() {
        let mut state = 0x1234_5678_9abc_def1u64;
        for _ in 0..20_000 {
            let bytes: Vec<u8> = (0..1500)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    (state >> 24) as u8
                })
                .collect();
            check_against_reference(&bytes);
        }
    }

    #[test]
    fn extreme_values_match_the_scalar_reference() {
        for fill in [0x00u8, 0xff, 0x7f, 0x80] {
            for depth_selector in 0..3u8 {
                let mut bytes = vec![fill; 1500];
                bytes[0] = depth_selector;
                check_against_reference(&bytes);
            }
        }
    }
}
