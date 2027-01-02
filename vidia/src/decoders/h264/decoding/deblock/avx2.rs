//! The normal filter of samples of 8 bits for processors with AVX2, sixteen along an edge at once: those of luma or eight of
//! each plane of chroma.

use std::arch::x86_64::{
    __m128i, _mm_add_epi8, _mm_adds_epi8, _mm_adds_epu8, _mm_and_si128, _mm_andnot_si128, _mm_avg_epu8,
    _mm_blendv_epi8, _mm_cmpeq_epi8, _mm_cvtsi32_si128, _mm_loadl_epi64, _mm_loadu_si128, _mm_max_epi8, _mm_max_epu8,
    _mm_min_epi8, _mm_min_epu8, _mm_movemask_epi8, _mm_or_si128, _mm_packs_epi16, _mm_set1_epi8, _mm_set1_epi32,
    _mm_setr_epi8, _mm_setzero_si128, _mm_shuffle_epi8, _mm_storel_epi64, _mm_storeu_si128, _mm_sub_epi8,
    _mm_subs_epi8, _mm_subs_epu8, _mm_unpackhi_epi8, _mm_unpackhi_epi16, _mm_unpackhi_epi64, _mm_unpacklo_epi8,
    _mm_unpacklo_epi16, _mm_unpacklo_epi64, _mm_xor_si128, _mm256_add_epi16, _mm256_castsi256_si128,
    _mm256_cvtepu8_epi16, _mm256_extracti128_si256, _mm256_set1_epi16, _mm256_slli_epi16, _mm256_srai_epi16,
    _mm256_sub_epi16,
};

use super::{
    REACH,
    kernel::{LANES, Offsets, STRONGEST},
    strength::Strengths,
};
use crate::decoders::h264::tables::filter::{ALPHA, BETA, CLIPS};

const LAST_INDEX: usize = ALPHA.len() - 1;
const HALF: usize = LANES / 2;

/// The entries of [`CLIPS`] by their index and then by the strength, nothing for none.
static CLIPS_BY_STRENGTH: [[u8; STRONGEST as usize]; ALPHA.len()] = {
    let mut clips = [[0; STRONGEST as usize]; ALPHA.len()];
    let mut index = 0;
    while index < clips.len() {
        let mut strength = 1;
        while strength < STRONGEST as usize {
            clips[index][strength] = CLIPS[strength - 1][index];
            strength += 1;
        }
        index += 1;
    }
    clips
};

/// Thresholds of every sample.
#[derive(Clone, Copy)]
struct Thresholds {
    alpha: __m128i,
    beta: __m128i,
    clip: __m128i,
    /// All bits where the strength is zero.
    is_left: __m128i,
}

/// For the same pieces of two halves with a quantiser each. `None` when nothing is filtered.
#[target_feature(enable = "avx2")]
#[inline]
fn thresholds<const IS_CHROMA: bool>(
    strengths: Strengths,
    quantisers: [i32; 2],
    offsets: Offsets,
) -> Option<Thresholds> {
    let limit = |value: i32| value.clamp(0, LAST_INDEX as i32) as usize;
    let of_half = |quantiser: i32| {
        let index = limit(quantiser + offsets.alpha);
        (ALPHA[index], BETA[limit(quantiser + offsets.beta)], index)
    };
    let (first, second) = (of_half(quantisers[0]), of_half(quantisers[1]));
    if (first.0 == 0 || first.1 == 0) && (second.0 == 0 || second.1 == 0) {
        return None;
    }
    let pieces = if IS_CHROMA {
        _mm_setr_epi8(0, 0, 1, 1, 2, 2, 3, 3, 0, 0, 1, 1, 2, 2, 3, 3)
    } else {
        _mm_setr_epi8(0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3)
    };
    let strengths = _mm_shuffle_epi8(_mm_cvtsi32_si128(i32::from_le_bytes(strengths)), pieces);
    let all = |value: u8| _mm_set1_epi8(value as i8);
    let clips = |index: usize| {
        let by_strength = _mm_set1_epi32(i32::from_le_bytes(CLIPS_BY_STRENGTH[index]));
        _mm_shuffle_epi8(by_strength, strengths)
    };
    let is_left = _mm_cmpeq_epi8(strengths, _mm_setzero_si128());
    Some(if IS_CHROMA {
        Thresholds {
            alpha: _mm_unpacklo_epi64(all(first.0), all(second.0)),
            beta: _mm_unpacklo_epi64(all(first.1), all(second.1)),
            clip: _mm_unpacklo_epi64(clips(first.2), clips(second.2)),
            is_left,
        }
    } else {
        Thresholds {
            alpha: all(first.0),
            beta: all(first.1),
            clip: clips(first.2),
            is_left,
        }
    })
}

/// All bits where the samples are as far from each other as the threshold or farther.
#[target_feature(enable = "avx2")]
#[inline]
fn is_far(a: __m128i, b: __m128i, threshold: __m128i) -> __m128i {
    let distance = _mm_or_si128(_mm_subs_epu8(a, b), _mm_subs_epu8(b, a));
    _mm_cmpeq_epi8(_mm_subs_epu8(threshold, distance), _mm_setzero_si128())
}

/// Where the filter leaves the samples as they are. `None` when it does that everywhere.
#[target_feature(enable = "avx2")]
#[inline]
fn left([p1, p0, q0, q1]: [__m128i; 4], thresholds: &Thresholds) -> Option<__m128i> {
    const ALL: i32 = 0xffff;
    let is_edge = is_far(p0, q0, thresholds.alpha);
    let is_rough = _mm_or_si128(is_far(p1, p0, thresholds.beta), is_far(q1, q0, thresholds.beta));
    let is_left = _mm_or_si128(_mm_or_si128(is_edge, is_rough), thresholds.is_left);
    (_mm_movemask_epi8(is_left) != ALL).then_some(is_left)
}

/// The new samples next to the edge, which move by at most `most`.
#[target_feature(enable = "avx2")]
#[inline]
fn nearest([p1, p0, q0, q1]: [__m128i; 4], most: __m128i) -> [__m128i; 2] {
    let wide = [p1, p0, q0, q1].map(|samples| _mm256_cvtepu8_epi16(samples));
    let step = _mm256_slli_epi16::<2>(_mm256_sub_epi16(wide[2], wide[1]));
    let sum = _mm256_add_epi16(
        _mm256_add_epi16(step, _mm256_sub_epi16(wide[0], wide[3])),
        _mm256_set1_epi16(4),
    );
    let delta = _mm256_srai_epi16::<3>(sum);
    let delta = _mm_packs_epi16(_mm256_castsi256_si128(delta), _mm256_extracti128_si256::<1>(delta));
    let delta = _mm_max_epi8(_mm_min_epi8(delta, most), _mm_sub_epi8(_mm_setzero_si128(), most));
    // sums of samples and signed values saturate at both ends when the samples are signed as well
    let sign = _mm_set1_epi8(i8::MIN);
    [
        _mm_xor_si128(_mm_adds_epi8(_mm_xor_si128(p0, sign), delta), sign),
        _mm_xor_si128(_mm_subs_epi8(_mm_xor_si128(q0, sign), delta), sign),
    ]
}

/// The second sample from the edge, from the third one and the average of the nearest two.
#[target_feature(enable = "avx2")]
#[inline]
fn second(third: __m128i, second: __m128i, middle: __m128i, clip: __m128i) -> __m128i {
    // averages are rounded up, this one has to be rounded down
    let odd = _mm_and_si128(_mm_xor_si128(third, middle), _mm_set1_epi8(1));
    let target = _mm_sub_epi8(_mm_avg_epu8(third, middle), odd);
    _mm_min_epu8(
        _mm_max_epu8(target, _mm_subs_epu8(second, clip)),
        _mm_adds_epu8(second, clip),
    )
}

/// New values of `p1`, `p0`, `q0` and `q1`, `None` when nothing changes. Takes the samples from `p2` to `q2`.
#[target_feature(enable = "avx2")]
#[inline]
fn luma([p2, p1, p0, q0, q1, q2]: [__m128i; 6], thresholds: &Thresholds) -> Option<[__m128i; 4]> {
    let near = [p1, p0, q0, q1];
    let is_left = left(near, thresholds)?;
    let clip = thresholds.clip;
    let p_is_rough = is_far(p2, p0, thresholds.beta);
    let q_is_rough = is_far(q2, q0, thresholds.beta);
    let one = _mm_set1_epi8(1);
    let most = _mm_add_epi8(_mm_andnot_si128(p_is_rough, one), _mm_andnot_si128(q_is_rough, one));
    let most = _mm_andnot_si128(is_left, _mm_add_epi8(most, clip));
    let [new_p0, new_q0] = nearest(near, most);
    let middle = _mm_avg_epu8(p0, q0);
    let new_p1 = second(p2, p1, middle, clip);
    let new_q1 = second(q2, q1, middle, clip);
    Some([
        _mm_blendv_epi8(new_p1, p1, _mm_or_si128(p_is_rough, is_left)),
        new_p0,
        new_q0,
        _mm_blendv_epi8(new_q1, q1, _mm_or_si128(q_is_rough, is_left)),
    ])
}

/// New values of `p0` and `q0`, `None` when nothing changes.
#[target_feature(enable = "avx2")]
#[inline]
fn chroma(near: [__m128i; 4], thresholds: &Thresholds) -> Option<[__m128i; 2]> {
    let is_left = left(near, thresholds)?;
    let most = _mm_andnot_si128(is_left, _mm_add_epi8(thresholds.clip, _mm_set1_epi8(1)));
    Some(nearest(near, most))
}

/// Samples on both sides of a horizontal edge; the slices begin at the farthest row that is read and at `q0`.
pub(super) struct Sides<'a> {
    pub(super) upper: &'a mut [u8],
    pub(super) lower: &'a mut [u8],
}

#[target_feature(enable = "avx2")]
#[inline]
fn load(samples: &[u8]) -> __m128i {
    let samples: &[u8] = &samples[..LANES];
    // SAFETY: the slice has all the bytes that are read, at any alignment.
    unsafe { _mm_loadu_si128(samples.as_ptr().cast()) }
}

#[target_feature(enable = "avx2")]
#[inline]
fn store(samples: &mut [u8], values: __m128i) {
    let samples: &mut [u8] = &mut samples[..LANES];
    // SAFETY: the slice has all the bytes that are written, at any alignment.
    unsafe { _mm_storeu_si128(samples.as_mut_ptr().cast(), values) };
}

#[target_feature(enable = "avx2")]
#[inline]
fn load_half(samples: &[u8]) -> __m128i {
    let samples: &[u8] = &samples[..HALF];
    // SAFETY: the slice has all the bytes that are read, at any alignment.
    unsafe { _mm_loadl_epi64(samples.as_ptr().cast()) }
}

#[target_feature(enable = "avx2")]
#[inline]
fn store_half(samples: &mut [u8], values: __m128i) {
    let samples: &mut [u8] = &mut samples[..HALF];
    // SAFETY: the slice has all the bytes that are written, at any alignment.
    unsafe { _mm_storel_epi64(samples.as_mut_ptr().cast(), values) };
}

/// Filters across a horizontal edge of luma, whose upper side begins with `p2`.
#[target_feature(enable = "avx2")]
pub(super) fn horizontal_luma(
    Sides { upper, lower }: Sides<'_>,
    distance: usize,
    strengths: Strengths,
    quantiser: i32,
    offsets: Offsets,
) {
    let Some(thresholds) = thresholds::<false>(strengths, [quantiser; 2], offsets) else {
        return;
    };
    let samples = [
        load(upper),
        load(&upper[distance..]),
        load(&upper[2 * distance..]),
        load(lower),
        load(&lower[distance..]),
        load(&lower[2 * distance..]),
    ];
    if let Some([p1, p0, q0, q1]) = luma(samples, &thresholds) {
        store(&mut upper[distance..], p1);
        store(&mut upper[2 * distance..], p0);
        store(lower, q0);
        store(&mut lower[distance..], q1);
    }
}

/// Filters across a horizontal edge of both planes of chroma, whose upper sides begin with `p1`.
#[target_feature(enable = "avx2")]
pub(super) fn horizontal_chroma(
    [first, second]: [Sides<'_>; 2],
    distance: usize,
    strengths: Strengths,
    quantisers: [i32; 2],
    offsets: Offsets,
) {
    let Some(thresholds) = thresholds::<true>(strengths, quantisers, offsets) else {
        return;
    };
    let both = |first: &[u8], second: &[u8]| _mm_unpacklo_epi64(load_half(first), load_half(second));
    let samples = [
        both(first.upper, second.upper),
        both(&first.upper[distance..], &second.upper[distance..]),
        both(first.lower, second.lower),
        both(&first.lower[distance..], &second.lower[distance..]),
    ];
    if let Some([p0, q0]) = chroma(samples, &thresholds) {
        store_half(&mut first.upper[distance..], p0);
        store_half(&mut second.upper[distance..], _mm_unpackhi_epi64(p0, p0));
        store_half(first.lower, q0);
        store_half(second.lower, _mm_unpackhi_epi64(q0, q0));
    }
}

/// The samples from `p3` to `q3` of all lanes, which are rows of the picture that `row` finds.
#[target_feature(enable = "avx2")]
#[inline]
fn columns<'a>(row: impl Fn(usize) -> &'a [u8]) -> [__m128i; 2 * REACH] {
    let mut pairs = [_mm_setzero_si128(); HALF];
    for (lane, pair) in pairs.iter_mut().enumerate() {
        *pair = _mm_unpacklo_epi8(load_half(row(lane)), load_half(row(lane + HALF)));
    }
    let low = |a: usize, b: usize| _mm_unpacklo_epi8(pairs[a], pairs[b]);
    let high = |a: usize, b: usize| _mm_unpackhi_epi8(pairs[a], pairs[b]);
    let turned = |fours: [__m128i; 4]| {
        let low = [
            _mm_unpacklo_epi8(fours[0], fours[2]),
            _mm_unpacklo_epi8(fours[1], fours[3]),
        ];
        let high = [
            _mm_unpackhi_epi8(fours[0], fours[2]),
            _mm_unpackhi_epi8(fours[1], fours[3]),
        ];
        [
            _mm_unpacklo_epi8(low[0], low[1]),
            _mm_unpackhi_epi8(low[0], low[1]),
            _mm_unpacklo_epi8(high[0], high[1]),
            _mm_unpackhi_epi8(high[0], high[1]),
        ]
    };
    let [p3, p2, p1, p0] = turned([low(0, 4), low(1, 5), low(2, 6), low(3, 7)]);
    let [q0, q1, q2, q3] = turned([high(0, 4), high(1, 5), high(2, 6), high(3, 7)]);
    [p3, p2, p1, p0, q0, q1, q2, q3]
}

/// Filters across a vertical edge of luma. The samples begin with `p3` of the first row.
#[target_feature(enable = "avx2")]
pub(super) fn vertical_luma(
    samples: &mut [u8],
    distance: usize,
    strengths: Strengths,
    quantiser: i32,
    offsets: Offsets,
) {
    const CHANGED: usize = 4;
    let Some(thresholds) = thresholds::<false>(strengths, [quantiser; 2], offsets) else {
        return;
    };
    let [_, near @ .., _] = columns(|lane| &samples[lane * distance..]);
    let Some([p1, p0, q0, q1]) = luma(near, &thresholds) else {
        return;
    };
    let of_p = [_mm_unpacklo_epi8(p1, p0), _mm_unpackhi_epi8(p1, p0)];
    let of_q = [_mm_unpacklo_epi8(q0, q1), _mm_unpackhi_epi8(q0, q1)];
    let quarters = [
        _mm_unpacklo_epi16(of_p[0], of_q[0]),
        _mm_unpackhi_epi16(of_p[0], of_q[0]),
        _mm_unpacklo_epi16(of_p[1], of_q[1]),
        _mm_unpackhi_epi16(of_p[1], of_q[1]),
    ];
    let mut lanes = [[0; LANES]; CHANGED];
    for (to, quarter) in lanes.iter_mut().zip(quarters) {
        store(to, quarter);
    }
    for (lane, from) in lanes.as_flattened().as_chunks::<CHANGED>().0.iter().enumerate() {
        samples[lane * distance + REACH - CHANGED / 2..][..CHANGED].copy_from_slice(from);
    }
}

/// Filters across a vertical edge of both planes of chroma. The samples of each begin with `p3` of the first row, although
/// only two on each side count.
#[target_feature(enable = "avx2")]
pub(super) fn vertical_chroma(
    planes: [&mut [u8]; 2],
    distance: usize,
    strengths: Strengths,
    quantisers: [i32; 2],
    offsets: Offsets,
) {
    const CHANGED: usize = 2;
    let Some(thresholds) = thresholds::<true>(strengths, quantisers, offsets) else {
        return;
    };
    let [_, _, p1, p0, q0, q1, _, _] = columns(|lane| &planes[lane / HALF][lane % HALF * distance..]);
    let Some([p0, q0]) = chroma([p1, p0, q0, q1], &thresholds) else {
        return;
    };
    let mut lanes = [[0; LANES]; CHANGED];
    store(&mut lanes[0], _mm_unpacklo_epi8(p0, q0));
    store(&mut lanes[1], _mm_unpackhi_epi8(p0, q0));
    for (plane, lanes) in planes.into_iter().zip(&lanes) {
        for (row, from) in lanes.as_chunks::<CHANGED>().0.iter().enumerate() {
            plane[row * distance + REACH - CHANGED / 2..][..CHANGED].copy_from_slice(from);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::{
        common::simd::has_avx2,
        h264::decoding::deblock::kernel::{self, Lanes},
    };

    const DISTANCE: usize = 24;
    const LARGEST: i32 = 255;
    const OFFSETS: Offsets = Offsets {
        alpha: 2,
        beta: -2,
        bit_depth: 8,
    };

    /// Smooth and rough samples, strengths and two quantisers.
    fn cases() -> impl Iterator<Item = ([u8; DISTANCE * LANES], Strengths, [i32; 2])> {
        let mut state = 1_u32;
        let mut random = move || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state >> 16
        };
        (0..2000).map(move |case| {
            let (base, spread) = (random() % 256, [3, 12, 40, 256][case % 4]);
            let samples = std::array::from_fn(|_| (base + random() % spread).min(255) as u8);
            let strengths = std::array::from_fn(|_| (random() % u32::from(STRONGEST)) as u8);
            (samples, strengths, [random() as i32 % 52, random() as i32 % 52])
        })
    }

    /// What the portable filter makes of the same samples, each lane eight of them across the edge.
    fn expected(lanes: &Lanes<u8>, strengths: Strengths, quantisers: [i32; 2], is_chroma: bool) -> Lanes<u8> {
        let mut lanes = *lanes;
        let thresholds = if is_chroma {
            let strengths: [u8; 8] = std::array::from_fn(|piece| strengths[piece % 4]);
            kernel::Thresholds::new(&strengths, &std::array::from_fn(|piece| quantisers[piece / 4]), OFFSETS)
        } else {
            kernel::Thresholds::new(&strengths, &[quantisers[0]; 4], OFFSETS)
        };
        if let Some(thresholds) = thresholds {
            kernel::filter_lanes::<u8>(&mut lanes, &thresholds, false, is_chroma, LARGEST);
        }
        lanes
    }

    #[test]
    fn vertical_edges_are_those_of_the_portable_filter() {
        if !has_avx2() {
            return;
        }
        let lanes_of = |samples: &[u8]| -> Lanes<u8> {
            std::array::from_fn(|lane| std::array::from_fn(|column| samples[lane * DISTANCE + column]))
        };
        for (samples, strengths, quantisers) in cases() {
            let lanes = lanes_of(&samples);
            let mut luma = samples;
            // SAFETY: the processor was just asked for these features.
            unsafe { vertical_luma(&mut luma, DISTANCE, strengths, quantisers[0], OFFSETS) };
            assert_eq!(lanes_of(&luma), expected(&lanes, strengths, quantisers, false));
            let mut chroma = samples;
            let planes = chroma.split_at_mut(HALF * DISTANCE).into();
            // SAFETY: as above.
            unsafe { vertical_chroma(planes, DISTANCE, strengths, quantisers, OFFSETS) };
            assert_eq!(lanes_of(&chroma), expected(&lanes, strengths, quantisers, true));
        }
    }

    #[test]
    fn horizontal_edges_are_those_of_the_portable_filter() {
        if !has_avx2() {
            return;
        }
        // four rows on each side, of which luma uses three and chroma two; the planes of chroma lie side by side
        let lanes_of = |samples: &[u8]| -> Lanes<u8> {
            std::array::from_fn(|lane| std::array::from_fn(|row| samples[row * DISTANCE + lane]))
        };
        for (samples, strengths, quantisers) in cases() {
            let lanes = lanes_of(&samples);
            let mut luma = samples;
            let (upper, lower) = luma.split_at_mut(REACH * DISTANCE);
            let sides = Sides {
                upper: &mut upper[DISTANCE..],
                lower,
            };
            // SAFETY: the processor was just asked for these features.
            unsafe { horizontal_luma(sides, DISTANCE, strengths, quantisers[0], OFFSETS) };
            assert_eq!(lanes_of(&luma), expected(&lanes, strengths, quantisers, false));

            let (mut first, mut second) = (samples, samples);
            second.copy_within(HALF.., 0);
            let planes = [&mut first, &mut second].map(|plane| {
                let (upper, lower) = plane.split_at_mut(REACH * DISTANCE);
                Sides {
                    upper: &mut upper[2 * DISTANCE..],
                    lower,
                }
            });
            // SAFETY: as above.
            unsafe { horizontal_chroma(planes, DISTANCE, strengths, quantisers, OFFSETS) };
            let (first, second) = (lanes_of(&first), lanes_of(&second));
            let both = std::array::from_fn(|lane| if lane < HALF { first[lane] } else { second[lane - HALF] });
            assert_eq!(both, expected(&lanes, strengths, quantisers, true));
        }
    }
}
