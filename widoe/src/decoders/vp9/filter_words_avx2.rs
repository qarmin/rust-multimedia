//! The loop filter for samples of more than 8 bits, two pieces of an edge at once, which AVX2 allows.
//!
//! Each half of a vector has the eight samples of a piece. Without sign, 16 bits are enough for sums of 16 samples of
//! up to 12 bits.

use core::arch::x86_64::{
    __m256i, _mm_loadu_si128, _mm_storeu_si128, _mm256_abs_epi16, _mm256_add_epi16, _mm256_and_si256,
    _mm256_andnot_si256, _mm256_blendv_epi8, _mm256_castsi256_si128, _mm256_cmpgt_epi16, _mm256_extracti128_si256,
    _mm256_max_epi16, _mm256_min_epi16, _mm256_set_m128i, _mm256_set1_epi16, _mm256_setzero_si256, _mm256_srai_epi16,
    _mm256_sub_epi16, _mm256_testz_si256, _mm256_unpackhi_epi16, _mm256_unpacklo_epi16,
};

use super::{
    block::TransformSize,
    filter::{Between, NEAR, Piece, REACH},
    filter_avx2::means_of_words,
    picture::{Area, LANES},
};

/// Pieces that share a vector.
pub(super) const PIECES: usize = 2;
/// Samples of both pieces, from the one furthest in front of the edge to that behind it.
type Across<const COUNT: usize> = [__m256i; COUNT];

/// Turns columns into rows in both halves.
#[target_feature(enable = "avx2")]
#[inline]
fn transposed(rows: &[__m256i]) -> Across<LANES> {
    let mut turned = [_mm256_setzero_si256(); LANES];
    turned.copy_from_slice(rows);
    for _ in 0..LANES.ilog2() {
        let from = turned;
        for index in 0..LANES / 2 {
            turned[2 * index] = _mm256_unpacklo_epi16(from[index], from[index + LANES / 2]);
            turned[2 * index + 1] = _mm256_unpackhi_epi16(from[index], from[index + LANES / 2]);
        }
    }
    turned
}

#[target_feature(enable = "avx2")]
#[inline]
fn load_rows<const COUNT: usize>(samples: &[u16], starts: [usize; PIECES], stride: usize) -> Across<COUNT> {
    let [first, second] = starts.map(|start| &samples[start..][..(COUNT - 1) * stride + LANES]);
    let mut rows = [_mm256_setzero_si256(); COUNT];
    for (index, row) in rows.iter_mut().enumerate() {
        // SAFETY: the last row begins at `(COUNT - 1) * stride` and still has eight samples.
        let load = |piece: &[u16]| unsafe { _mm_loadu_si128(piece.as_ptr().add(index * stride).cast()) };
        *row = _mm256_set_m128i(load(second), load(first));
    }
    rows
}

/// Stores the first half at the first position and so on.
#[target_feature(enable = "avx2")]
#[inline]
fn store_rows(rows: &[__m256i], samples: &mut [u16], starts: impl Iterator<Item = usize>, stride: usize) {
    for (piece, start) in starts.enumerate() {
        let samples = &mut samples[start..][..(rows.len() - 1) * stride + LANES];
        for (index, &row) in rows.iter().enumerate() {
            let half = if piece == 0 {
                _mm256_castsi256_si128(row)
            } else {
                _mm256_extracti128_si256::<1>(row)
            };
            // SAFETY: the last row begins at `(rows.len() - 1) * stride` and still has room for eight samples.
            unsafe { _mm_storeu_si128(samples.as_mut_ptr().add(index * stride).cast(), half) };
        }
    }
}

#[target_feature(enable = "avx2")]
#[inline]
fn distance(a: __m256i, b: __m256i) -> __m256i {
    _mm256_abs_epi16(_mm256_sub_epi16(a, b))
}

/// Whether any of the samples differs by more than `limit` from the one at the edge on their side.
#[target_feature(enable = "avx2")]
#[inline]
fn is_above<const COUNT: usize>(
    before: [__m256i; COUNT],
    behind: [__m256i; COUNT],
    edge: [__m256i; 2],
    limit: i16,
) -> __m256i {
    let mut largest = _mm256_setzero_si256();
    for (p, q) in before.into_iter().zip(behind) {
        largest = _mm256_max_epi16(largest, _mm256_max_epi16(distance(p, edge[0]), distance(q, edge[1])));
    }
    _mm256_cmpgt_epi16(largest, _mm256_set1_epi16(limit))
}

#[target_feature(enable = "avx2")]
#[inline]
fn is_nowhere(mask: __m256i) -> bool {
    _mm256_testz_si256(mask, mask) != 0
}

/// Changes up to two samples on each side of the selected lanes. `s` are those.
#[target_feature(enable = "avx2")]
#[inline]
fn sharpen(s: &mut [__m256i], is_selected: __m256i, is_varied: __m256i, bit_depth: u8) {
    let middle = 0x80 << (bit_depth - 8);
    let (lowest, highest) = (_mm256_set1_epi16(-middle), _mm256_set1_epi16(middle - 1));
    let middle = _mm256_set1_epi16(middle);
    let clamp = |value| _mm256_max_epi16(_mm256_min_epi16(value, highest), lowest);
    let plus = |value, number| _mm256_add_epi16(value, _mm256_set1_epi16(number));
    let [p1, p0] = [_mm256_sub_epi16(s[0], middle), _mm256_sub_epi16(s[1], middle)];
    let [q0, q1] = [_mm256_sub_epi16(s[2], middle), _mm256_sub_epi16(s[3], middle)];
    let step = _mm256_sub_epi16(q0, p0);
    let outer = _mm256_and_si256(clamp(_mm256_sub_epi16(p1, q1)), is_varied);
    let thrice = _mm256_add_epi16(_mm256_add_epi16(step, step), step);
    let base = clamp(_mm256_add_epi16(outer, thrice));
    let first = _mm256_srai_epi16::<3>(clamp(plus(base, 4)));
    let second = _mm256_srai_epi16::<3>(clamp(plus(base, 3)));
    let outer = _mm256_andnot_si256(is_varied, _mm256_srai_epi16::<1>(plus(first, 1)));
    let results = [
        _mm256_add_epi16(p1, outer),
        _mm256_add_epi16(p0, second),
        _mm256_sub_epi16(q0, first),
        _mm256_sub_epi16(q1, outer),
    ];
    for (to, result) in s.iter_mut().zip(results) {
        *to = _mm256_blendv_epi8(*to, _mm256_add_epi16(clamp(result), middle), is_selected);
    }
}

/// Which lanes are filtered at all and which ones have a step next to the edge.
#[target_feature(enable = "avx2")]
#[inline]
fn selected(near: &Across<{ 2 * NEAR }>, [first, last]: [&Piece; PIECES]) -> (__m256i, __m256i) {
    let by_piece = |value: fn(&Piece) -> i16| {
        let both = _mm256_set1_epi16(value(first));
        _mm256_set_m128i(
            _mm256_castsi256_si128(_mm256_set1_epi16(value(last))),
            _mm256_castsi256_si128(both),
        )
    };
    let &[p3, p2, p1, p0, q0, q1, q2, q3] = near;
    let next_to_edge = _mm256_max_epi16(distance(p1, p0), distance(q1, q0));
    let further = _mm256_max_epi16(
        _mm256_max_epi16(distance(p3, p2), distance(p2, p1)),
        _mm256_max_epi16(distance(q2, q1), distance(q3, q2)),
    );
    let step = distance(p0, q0);
    let step = _mm256_add_epi16(_mm256_add_epi16(step, step), _mm256_srai_epi16::<1>(distance(p1, q1)));
    let is_rough = _mm256_cmpgt_epi16(
        _mm256_max_epi16(next_to_edge, further),
        by_piece(|piece| piece.strength.limit),
    );
    let is_steep = _mm256_cmpgt_epi16(step, by_piece(|piece| piece.strength.edge_limit));
    let is_filtered = _mm256_andnot_si256(is_steep, _mm256_andnot_si256(is_rough, _mm256_set1_epi16(-1)));
    let is_varied = _mm256_cmpgt_epi16(next_to_edge, by_piece(|piece| piece.strength.variance));
    (is_filtered, is_varied)
}

/// All bits are set in the lanes of the pieces whose transforms are at least as large.
#[target_feature(enable = "avx2")]
#[inline]
fn reaches([first, last]: [&Piece; PIECES], size: TransformSize) -> __m256i {
    let mask = |piece: &Piece| _mm256_castsi256_si128(_mm256_set1_epi16(-i16::from(piece.size >= size)));
    _mm256_set_m128i(mask(last), mask(first))
}

/// Filters one or two pieces of samples with this bit depth.
#[target_feature(enable = "avx2")]
#[inline]
pub(super) fn filter_pieces(plane: &mut Area<'_, u16>, pieces: &[Piece], between: Between, bit_depth: u8) {
    let [Some(first), Some(last)] = [pieces.first(), pieces.last()] else {
        return;
    };
    let both = [first, last];
    let positions = both.map(|piece| piece.position);
    let (samples, stride) = (&mut *plane.samples, plane.stride);
    let mut near = match between {
        Between::Rows => load_rows(samples, positions.map(|position| position - NEAR * stride), stride),
        Between::Columns => transposed(&load_rows::<LANES>(
            samples,
            positions.map(|position| position - NEAR),
            stride,
        )),
    };
    let (is_filtered, is_varied) = selected(&near, both);
    if is_nowhere(is_filtered) {
        return;
    }
    let before = near;
    let [p3, p2, p1, p0, q0, q1, q2, q3] = near;
    let unit = 1 << (bit_depth - 8);
    let may_be_flat = _mm256_and_si256(is_filtered, reaches(both, TransformSize::T8x8));
    let is_flat = _mm256_andnot_si256(is_above([p3, p2, p1], [q3, q2, q1], [p0, q0], unit), may_be_flat);
    let starts = || pieces.iter().map(|piece| piece.position);
    if is_nowhere(is_flat) {
        sharpen(&mut near[2..6], is_filtered, is_varied, bit_depth);
        return match between {
            Between::Rows => store_rows(&near[2..6], samples, starts().map(|start| start - 2 * stride), stride),
            Between::Columns => {
                store_rows(&transposed(&near), samples, starts().map(|start| start - NEAR), stride);
            }
        };
    }
    sharpen(
        &mut near[2..6],
        _mm256_andnot_si256(is_flat, is_filtered),
        is_varied,
        bit_depth,
    );
    for (to, mean) in near.iter_mut().zip(means_of_words(&before)) {
        *to = _mm256_blendv_epi8(*to, mean, is_flat);
    }
    let may_be_wide = _mm256_and_si256(is_flat, reaches(both, TransformSize::T16x16));
    let mut all = if is_nowhere(may_be_wide) {
        None
    } else {
        Some(match between {
            Between::Rows => load_rows(samples, positions.map(|position| position - REACH * stride), stride),
            Between::Columns => {
                let left = load_rows::<LANES>(samples, positions.map(|position| position - REACH), stride);
                let right = load_rows::<LANES>(samples, positions, stride);
                let mut all = [p0; 2 * REACH];
                all[..REACH].copy_from_slice(&transposed(&left));
                all[REACH..].copy_from_slice(&transposed(&right));
                all
            }
        })
    };
    let is_wide = all.as_ref().map(|&[p7, p6, p5, p4, .., q4, q5, q6, q7]| {
        _mm256_andnot_si256(
            is_above([p7, p6, p5, p4], [q7, q6, q5, q4], [p0, q0], unit),
            may_be_wide,
        )
    });
    if let (Some(all), Some(is_wide)) = (&mut all, is_wide.filter(|&is_wide| !is_nowhere(is_wide))) {
        let means = means_of_words(all);
        all[NEAR..REACH + NEAR].copy_from_slice(&near);
        for (to, mean) in all.iter_mut().zip(means) {
            *to = _mm256_blendv_epi8(*to, mean, is_wide);
        }
        return match between {
            Between::Rows => {
                let rows = &all[1..2 * REACH - 1];
                store_rows(
                    rows,
                    samples,
                    starts().map(|start| start - (REACH - 1) * stride),
                    stride,
                );
            }
            Between::Columns => {
                store_rows(
                    &transposed(&all[..REACH]),
                    samples,
                    starts().map(|start| start - REACH),
                    stride,
                );
                store_rows(&transposed(&all[REACH..]), samples, starts(), stride);
            }
        };
    }
    match between {
        Between::Rows => store_rows(&near[1..7], samples, starts().map(|start| start - 3 * stride), stride),
        Between::Columns => store_rows(&transposed(&near), samples, starts().map(|start| start - NEAR), stride),
    }
}
