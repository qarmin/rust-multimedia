//! The luma filter for eight lines at once, two parts of an edge with a decision for each. Samples have at most 10 bits.

use core::arch::x86_64::{
    __m128i, _mm_abs_epi16, _mm_add_epi16, _mm_and_si128, _mm_avg_epu16, _mm_blendv_epi8, _mm_cmplt_epi16,
    _mm_cvtepu8_epi16, _mm_loadu_si64, _mm_max_epi16, _mm_min_epi16, _mm_movemask_epi8, _mm_mullo_epi16,
    _mm_packus_epi16, _mm_set_epi64x, _mm_set1_epi16, _mm_setzero_si128, _mm_slli_epi16, _mm_srai_epi16,
    _mm_storeu_si64, _mm_sub_epi16,
};

use super::{Edge, LINES, Strength};
use crate::decoders::{
    common::simd::avx2::{load_8, store_8, turn_8},
    hevc::format::Sample,
};

/// Bits of samples with which no sum leaves 16 bits.
pub const MOST_BITS: u32 = 10;
const SIDE: usize = 8;

#[target_feature(enable = "avx2")]
#[inline]
fn load<S: Sample>(samples: &[S]) -> __m128i {
    let samples = &samples[..SIDE];
    if let Some(samples) = S::bytes(samples).and_then(<[u8]>::first_chunk::<SIDE>) {
        // SAFETY: the array has the eight bytes that are read, at any alignment.
        return _mm_cvtepu8_epi16(unsafe { _mm_loadu_si64(samples.as_ptr()) });
    }
    let samples = S::words(samples).and_then(<[u16]>::first_chunk::<SIDE>);
    samples.map_or(_mm_setzero_si128(), |samples| {
        load_8(&samples.map(|sample| sample as i16))
    })
}

#[target_feature(enable = "avx2")]
#[inline]
fn store<S: Sample>(values: __m128i, target: &mut [S]) {
    let target = &mut target[..SIDE];
    if let Some(target) = S::bytes_mut(target).and_then(<[u8]>::first_chunk_mut::<SIDE>) {
        // SAFETY: the array has room for the eight bytes that are written, at any alignment.
        unsafe { _mm_storeu_si64(target.as_mut_ptr(), _mm_packus_epi16(values, values)) };
        return;
    }
    let mut words = [0; SIDE];
    store_8(values, &mut words);
    for (target, word) in target.iter_mut().zip(words) {
        *target = S::new(i32::from(word));
    }
}

/// A value for the lines of each part.
#[target_feature(enable = "avx2")]
#[inline]
fn of_parts(parts: [i32; 2]) -> __m128i {
    let lines = parts.map(|part| i64::from(part as u16) * 0x0001_0001_0001_0001);
    _mm_set_epi64x(lines[1], lines[0])
}

#[target_feature(enable = "avx2")]
#[inline]
fn mask_of(parts: [bool; 2]) -> __m128i {
    _mm_set_epi64x(-i64::from(parts[1]), -i64::from(parts[0]))
}

#[target_feature(enable = "avx2")]
#[inline]
fn clamp(value: __m128i, lowest: __m128i, highest: __m128i) -> __m128i {
    _mm_min_epi16(_mm_max_epi16(value, lowest), highest)
}

#[target_feature(enable = "avx2")]
#[inline]
fn sum<const COUNT: usize>(values: [__m128i; COUNT]) -> __m128i {
    let mut values = values.into_iter();
    let first = values.next().unwrap_or(_mm_setzero_si128());
    values.fold(first, |sum, value| _mm_add_epi16(sum, value))
}

/// Filters the lines of both parts of an edge, clauses 8.7.2.5.3, 8.7.2.5.6 and 8.7.2.5.7.
#[target_feature(enable = "avx2")]
#[inline]
pub fn filter_luma<S: Sample>(samples: &mut [S], edge: Edge, parts: [Option<Strength>; 2]) {
    let Edge { start, across, along } = edge;
    let is_vertical = across == 1;
    let samples = &mut samples[start - 4 * across..];
    let stride = if is_vertical { along } else { across };
    let mut rows = [_mm_setzero_si128(); SIDE];
    for (row, samples) in rows.iter_mut().zip(samples.chunks(stride)) {
        *row = load(samples);
    }
    let lines = if is_vertical { turn_8(rows) } else { rows };
    let Some(filtered) = filter_lines(lines, parts) else {
        return;
    };
    let rows = if is_vertical { turn_8(filtered) } else { filtered };
    for (&row, samples) in rows.iter().zip(samples.chunks_mut(stride)) {
        store(row, samples);
    }
}

/// The samples of eight lines from the fourth in front of the edge on, or nothing when none changes.
#[target_feature(enable = "avx2")]
#[inline]
fn filter_lines(samples: [__m128i; SIDE], parts: [Option<Strength>; 2]) -> Option<[__m128i; SIDE]> {
    let [p3, p2, p1, p0, q0, q1, q2, q3] = samples;
    let Strength { highest, changes, .. } = parts.iter().flatten().next()?;
    let beta = parts.map(|part| part.map_or(0, |strength| strength.beta));
    let tc = parts.map(|part| part.map_or(0, |strength| strength.tc));
    let bend = |a, b, c| _mm_abs_epi16(_mm_sub_epi16(_mm_add_epi16(a, c), _mm_slli_epi16::<1>(b)));
    let distance = |a, b| _mm_abs_epi16(_mm_sub_epi16(a, b));
    let bends = [bend(p2, p1, p0), bend(q2, q1, q0)];
    let mut by_line = [[0; SIDE]; 2];
    for (by_line, bends) in by_line.iter_mut().zip(bends) {
        store_8(bends, by_line);
    }
    // the first and the last line of each part decide
    let side_bends: [[i32; 2]; 2] = by_line.map(|lines| {
        std::array::from_fn(|part| i32::from(lines[part * LINES]) + i32::from(lines[part * LINES + LINES - 1]))
    });
    let is_filtered: [bool; 2] = std::array::from_fn(|part| side_bends[0][part] + side_bends[1][part] < beta[part]);
    if is_filtered == [false; 2] {
        return None;
    }
    let is_flat = _mm_and_si128(
        _mm_and_si128(
            _mm_cmplt_epi16(
                _mm_slli_epi16::<1>(_mm_add_epi16(bends[0], bends[1])),
                of_parts(beta.map(|beta| beta >> 2)),
            ),
            _mm_cmplt_epi16(
                _mm_add_epi16(distance(p3, p0), distance(q0, q3)),
                of_parts(beta.map(|beta| beta >> 3)),
            ),
        ),
        _mm_cmplt_epi16(distance(p0, q0), of_parts(tc.map(|tc| (5 * tc + 1) >> 1))),
    );
    let flat = _mm_movemask_epi8(is_flat);
    let is_strong: [bool; 2] = std::array::from_fn(|part| {
        let deciding = 0b11 << (2 * part * LINES) | 0b11 << (2 * (part * LINES + LINES - 1));
        flat & deciding == deciding
    });
    let (zero, highest) = (_mm_setzero_si128(), _mm_set1_epi16(*highest as i16));
    let limit = of_parts(tc);
    let filtered = mask_of(is_filtered);
    let mut results = samples;
    if is_strong[0] || is_strong[1] {
        let (double, four, two) = (_mm_slli_epi16::<1>(limit), _mm_set1_epi16(4), _mm_set1_epi16(2));
        let twice = |value| _mm_slli_epi16::<1>(value);
        let near = |value, old| {
            let value = clamp(value, _mm_sub_epi16(old, double), _mm_add_epi16(old, double));
            clamp(value, zero, highest)
        };
        let of_side = |[a3, a2, a1, a0, b0, b1]: [__m128i; 6]| {
            let middle = sum([a1, a0, b0]);
            [
                near(_mm_srai_epi16::<3>(sum([twice(a3), twice(a2), a2, middle, four])), a2),
                near(_mm_srai_epi16::<2>(sum([a2, middle, two])), a1),
                near(_mm_srai_epi16::<3>(sum([a2, twice(middle), b1, four])), a0),
            ]
        };
        [results[1], results[2], results[3]] = of_side([p3, p2, p1, p0, q0, q1]);
        [results[6], results[5], results[4]] = of_side([q3, q2, q1, q0, p0, p1]);
    }
    if !(is_strong[0] && is_strong[1]) {
        let times = |value, factor| _mm_mullo_epi16(value, _mm_set1_epi16(factor));
        let outer = _mm_sub_epi16(q1, p1);
        let delta = _mm_sub_epi16(times(_mm_sub_epi16(q0, p0), 9), times(outer, 3));
        let delta = _mm_srai_epi16::<4>(_mm_add_epi16(delta, _mm_set1_epi16(8)));
        let is_small = _mm_cmplt_epi16(_mm_abs_epi16(delta), times(limit, 10));
        let delta = clamp(delta, _mm_sub_epi16(zero, limit), limit);
        let half = _mm_srai_epi16::<1>(limit);
        let widens = |side: usize| {
            mask_of(std::array::from_fn(|part| {
                side_bends[side][part] < (beta[part] + (beta[part] >> 1)) >> 3
            }))
        };
        let second = |outer, old, inner, delta, is_wide| {
            let change = _mm_add_epi16(_mm_sub_epi16(_mm_avg_epu16(outer, inner), old), delta);
            let change = clamp(_mm_srai_epi16::<1>(change), _mm_sub_epi16(zero, half), half);
            clamp(_mm_add_epi16(old, _mm_and_si128(change, is_wide)), zero, highest)
        };
        let back = _mm_sub_epi16(zero, delta);
        let weak = [
            p2,
            second(p2, p1, p0, delta, widens(0)),
            clamp(_mm_add_epi16(p0, delta), zero, highest),
            clamp(_mm_add_epi16(q0, back), zero, highest),
            second(q2, q1, q0, back, widens(1)),
            q2,
        ];
        let strong = mask_of(is_strong);
        for ((result, weak), old) in results[1..].iter_mut().zip(weak).zip(&samples[1..]) {
            *result = _mm_blendv_epi8(_mm_blendv_epi8(*old, weak, is_small), *result, strong);
        }
    }
    for (index, (result, old)) in results.iter_mut().zip(samples).enumerate() {
        let is_changed = changes[usize::from(index >= SIDE / 2)];
        *result = if is_changed {
            _mm_blendv_epi8(old, *result, filtered)
        } else {
            old
        };
    }
    Some(results)
}

#[cfg(test)]
mod tests {
    use super::{super::filter_luma as filter_part, *};

    const STRIDE: usize = 24;

    fn compare<S: Sample + PartialEq>(depth: u32) {
        let mut state = 7_u32;
        let mut random = |end: u32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 12) % end
        };
        let highest = (1 << depth) - 1;
        let mut changed = 0;
        for round in 0..4000 {
            let spread = 1 + random(1 << (round % depth + 1));
            let base = random(1 << depth);
            let step = random(20);
            let samples: Vec<S> = (0..STRIDE * 16)
                .map(|index| {
                    let level = base + random(spread) + if index % STRIDE >= 8 { step } else { 0 };
                    S::new(level.min(highest) as i32)
                })
                .collect();
            let changes = [random(4) > 0, random(4) > 0];
            let parts = [0, 1].map(|_| {
                let strength = Strength {
                    beta: (random(65) << (depth - 8)) as i32,
                    tc: (random(25) << (depth - 8)) as i32,
                    highest: highest as i32,
                    changes,
                };
                (random(8) > 0).then_some(strength)
            });
            for (across, along) in [(1, STRIDE), (STRIDE, 1)] {
                let edge = Edge {
                    start: 8 * STRIDE.min(4 * along) + 8 * across,
                    across,
                    along,
                };
                let (mut fast, mut expected) = (samples.clone(), samples.clone());
                // SAFETY: only called when the processor has AVX2.
                unsafe { filter_luma(&mut fast, edge, parts) };
                for (part, strength) in parts.into_iter().enumerate() {
                    let start = edge.start + part * LINES * along;
                    if let Some(strength) = strength {
                        filter_part(&mut expected, Edge { start, ..edge }, strength);
                    }
                }
                assert_eq!(fast, expected, "round {round}, across {across}");
                changed += usize::from(fast != samples);
            }
        }
        assert!(changed > 1000, "{changed}");
    }

    #[test]
    fn eight_lines_are_filtered_like_two_parts() {
        if crate::decoders::common::simd::has_avx2() {
            compare::<u8>(8);
            compare::<u16>(10);
        }
    }
}
