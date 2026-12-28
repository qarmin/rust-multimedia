//! The loop filter of `filter_bytes` for twice as many pieces, which AVX2 allows.
//!
//! Both halves of a vector do the same for two pieces each, whose samples take eight lanes.

use core::arch::x86_64::{
    __m128i, __m256i, _mm_blend_epi32, _mm_loadl_epi64, _mm_setzero_si128, _mm_srli_epi64, _mm_storel_epi64,
    _mm_storeu_si32, _mm_unpackhi_epi64, _mm_unpacklo_epi64, _mm256_add_epi8, _mm256_add_epi16, _mm256_adds_epi8,
    _mm256_adds_epu8, _mm256_and_si256, _mm256_andnot_si256, _mm256_blendv_epi8, _mm256_castsi256_si128,
    _mm256_cmpeq_epi8, _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_max_epu8, _mm256_or_si256,
    _mm256_packus_epi16, _mm256_set_m128i, _mm256_set1_epi8, _mm256_set1_epi16, _mm256_setr_epi64x,
    _mm256_setzero_si256, _mm256_srli_epi16, _mm256_storeu_si256, _mm256_sub_epi8, _mm256_sub_epi16, _mm256_subs_epi8,
    _mm256_subs_epu8, _mm256_testz_si256, _mm256_unpackhi_epi8, _mm256_unpacklo_epi8, _mm256_xor_si256,
};

use super::{
    block::TransformSize,
    filter::{Between, NEAR, PIECES, Piece, REACH},
    picture::{Area, LANES},
};

const SIDES: usize = 2 * NEAR;
/// Samples of all pieces, from the one furthest in front of the edge to that behind it.
type Across = [__m256i; SIDES];

/// Which samples across an edge are loaded and stored.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    /// Four on each side.
    Near,
    /// The next four on each side.
    Far,
}

/// Rows of eight bytes.
#[target_feature(enable = "avx2")]
#[inline]
fn load_rows<const COUNT: usize>(samples: &[u8], start: usize, step: usize) -> [__m128i; COUNT] {
    let samples = &samples[start..][..(COUNT - 1) * step + LANES];
    let mut rows = [_mm_setzero_si128(); COUNT];
    // functions that take a closure do not become a part of code for AVX2, so there are loops everywhere
    for (index, row) in rows.iter_mut().enumerate() {
        // SAFETY: the last row begins at `(COUNT - 1) * step` and still has eight bytes.
        *row = unsafe { _mm_loadl_epi64(samples.as_ptr().add(index * step).cast()) };
    }
    rows
}

#[target_feature(enable = "avx2")]
#[inline]
fn store_rows(rows: &[__m128i], samples: &mut [u8], start: usize, step: usize) {
    let samples = &mut samples[start..][..(rows.len() - 1) * step + LANES];
    for (index, &row) in rows.iter().enumerate() {
        // SAFETY: the last row begins at `(rows.len() - 1) * step` and still has room for eight bytes.
        unsafe { _mm_storel_epi64(samples.as_mut_ptr().add(index * step).cast(), row) };
    }
}

/// Rows of the pieces, each of which takes eight lanes.
#[target_feature(enable = "avx2")]
#[inline]
fn joined(rows: [__m128i; PIECES]) -> __m256i {
    _mm256_set_m128i(
        _mm_unpacklo_epi64(rows[2], rows[3]),
        _mm_unpacklo_epi64(rows[0], rows[1]),
    )
}

/// The lanes of each piece.
#[target_feature(enable = "avx2")]
#[inline]
fn split(lanes: __m256i) -> [__m128i; PIECES] {
    let (low, high) = (_mm256_castsi256_si128(lanes), _mm256_extracti128_si256::<1>(lanes));
    [low, _mm_unpackhi_epi64(low, low), high, _mm_unpackhi_epi64(high, high)]
}

/// With the samples of a half numbered by vector and lane, this moves the highest bit of the number to its end.
#[target_feature(enable = "avx2")]
#[inline]
fn interleaved(from: &Across) -> Across {
    let mut to = [_mm256_setzero_si256(); SIDES];
    for index in 0..NEAR {
        to[2 * index] = _mm256_unpacklo_epi8(from[index], from[index + NEAR]);
        to[2 * index + 1] = _mm256_unpackhi_epi8(from[index], from[index + NEAR]);
    }
    to
}

/// Whether the pieces follow each other along an edge between rows, so that whole vectors can be loaded.
fn is_one_line(pieces: &[Piece]) -> bool {
    pieces.len() == PIECES && (1..PIECES).all(|index| pieces[index].position == pieces[0].position + index * LANES)
}

/// First rows of samples in front of the edge and behind it, as distances to it.
const fn rows_of(part: Part) -> [usize; 2] {
    match part {
        Part::Near => [NEAR, 0],
        Part::Far => [REACH, NEAR],
    }
}

#[target_feature(enable = "avx2")]
#[inline]
fn load(plane: &Area<'_, u8>, pieces: &[Piece], between: Between, part: Part) -> Across {
    let (samples, stride) = (&plane.samples[..], plane.stride);
    let mut across = [_mm256_setzero_si256(); SIDES];
    let [before, behind] = rows_of(part);
    if between == Between::Rows && is_one_line(pieces) {
        for (side, start) in [
            pieces[0].position - before * stride,
            pieces[0].position + behind * stride,
        ]
        .into_iter()
        .enumerate()
        {
            let samples = &samples[start..][..(NEAR - 1) * stride + PIECES * LANES];
            for row in 0..NEAR {
                // SAFETY: the last row begins at `(NEAR - 1) * stride` and still has as many bytes as a vector.
                across[side * NEAR + row] = unsafe { _mm256_loadu_si256(samples.as_ptr().add(row * stride).cast()) };
            }
        }
        return across;
    }
    // missing pieces are filled with the last one, which nobody stores
    let positions: [usize; PIECES] = std::array::from_fn(|piece| pieces[piece.min(pieces.len() - 1)].position);
    if between == Between::Rows {
        for (side, distance) in [before * stride, 0].into_iter().enumerate() {
            let behind = side * behind * stride;
            let mut rows = [[_mm_setzero_si128(); NEAR]; PIECES];
            for (rows, position) in rows.iter_mut().zip(positions) {
                *rows = load_rows(samples, position - distance + behind, stride);
            }
            for row in 0..NEAR {
                across[side * NEAR + row] = joined([rows[0][row], rows[1][row], rows[2][row], rows[3][row]]);
            }
        }
        return across;
    }
    let mut lines = [[_mm_setzero_si128(); LANES]; PIECES];
    for (lines, position) in lines.iter_mut().zip(positions) {
        *lines = load_rows(samples, position - before, stride);
        if part == Part::Far {
            let behind = load_rows::<LANES>(samples, position, stride);
            for (line, behind) in lines.iter_mut().zip(behind) {
                *line = _mm_blend_epi32::<0b10>(*line, behind);
            }
        }
    }
    for (index, lanes) in across.iter_mut().enumerate() {
        *lanes = _mm256_unpacklo_epi8(
            _mm256_set_m128i(lines[2][index], lines[0][index]),
            _mm256_set_m128i(lines[3][index], lines[1][index]),
        );
    }
    interleaved(&interleaved(&interleaved(&across)))
}

/// Stores all samples but the `kept` outermost ones on each side, which have not changed. Between columns it stores
/// those as well.
#[target_feature(enable = "avx2")]
#[inline]
fn store(plane: &mut Area<'_, u8>, pieces: &[Piece], between: Between, part: Part, kept: usize, across: &Across) {
    let (samples, stride) = (&mut plane.samples[..], plane.stride);
    if between == Between::Rows {
        let [before, behind] = rows_of(part);
        // the outermost samples are the first ones in front of the edge and the last ones behind it
        let sides = [
            (kept..NEAR, before * stride, 0),
            (NEAR..SIDES - kept, 0, behind * stride),
        ];
        for (rows, before, behind) in sides {
            let first = rows.start % NEAR * stride + behind;
            if is_one_line(pieces) {
                let start = pieces[0].position + first - before;
                let samples = &mut samples[start..][..(rows.len() - 1) * stride + PIECES * LANES];
                for (row, &lanes) in across[rows].iter().enumerate() {
                    // SAFETY: the last row begins at `(rows.len() - 1) * stride` and has room for a vector.
                    unsafe { _mm256_storeu_si256(samples.as_mut_ptr().add(row * stride).cast(), lanes) };
                }
                continue;
            }
            for (row, &lanes) in across[rows].iter().enumerate() {
                for (piece, lanes) in pieces.iter().zip(split(lanes)) {
                    store_rows(
                        &[lanes],
                        samples,
                        piece.position + first + row * stride - before,
                        stride,
                    );
                }
            }
        }
        return;
    }
    let lines = interleaved(&interleaved(&interleaved(across)));
    let mut rows = [[_mm256_castsi256_si128(lines[0]); LANES]; PIECES];
    for index in 0..NEAR {
        [
            rows[0][2 * index],
            rows[0][2 * index + 1],
            rows[2][2 * index],
            rows[2][2 * index + 1],
        ] = split(lines[index]);
        [
            rows[1][2 * index],
            rows[1][2 * index + 1],
            rows[3][2 * index],
            rows[3][2 * index + 1],
        ] = split(lines[NEAR + index]);
    }
    for (piece, rows) in pieces.iter().zip(&rows) {
        if part == Part::Near {
            store_rows(rows, samples, piece.position - NEAR, stride);
            continue;
        }
        let samples = &mut samples[piece.position - REACH..][..(LANES - 1) * stride + 2 * REACH];
        for (index, &row) in rows.iter().enumerate() {
            // SAFETY: the last row begins at `(LANES - 1) * stride` and has 16 bytes, of which the first and the last
            // four are written.
            unsafe {
                let start = samples.as_mut_ptr().add(index * stride);
                _mm_storeu_si32(start.cast(), row);
                _mm_storeu_si32(start.add(REACH + NEAR).cast(), _mm_srli_epi64::<32>(row));
            }
        }
    }
}

#[target_feature(enable = "avx2")]
#[inline]
fn distance(a: __m256i, b: __m256i) -> __m256i {
    _mm256_or_si256(_mm256_subs_epu8(a, b), _mm256_subs_epu8(b, a))
}

/// All bits are set in the lanes whose value is not above the limit.
#[target_feature(enable = "avx2")]
#[inline]
fn is_within(values: __m256i, limit: __m256i) -> __m256i {
    _mm256_cmpeq_epi8(_mm256_subs_epu8(values, limit), _mm256_setzero_si256())
}

/// The largest difference of any of the samples to the one at the edge on their side.
#[target_feature(enable = "avx2")]
#[inline]
fn is_even(before: [__m256i; 3], p0: __m256i, behind: [__m256i; 3], q0: __m256i) -> __m256i {
    let mut largest = _mm256_setzero_si256();
    for (p, q) in before.into_iter().zip(behind) {
        largest = _mm256_max_epu8(largest, _mm256_max_epu8(distance(p, p0), distance(q, q0)));
    }
    is_within(largest, _mm256_set1_epi8(1))
}

#[target_feature(enable = "avx2")]
#[inline]
fn is_nowhere(mask: __m256i) -> bool {
    _mm256_testz_si256(mask, mask) != 0
}

/// A number for each piece in all of its lanes.
#[target_feature(enable = "avx2")]
#[inline]
fn by_piece(pieces: &[Piece], value: impl Fn(&Piece) -> u8) -> __m256i {
    let [a, b, c, d]: [i64; PIECES] = std::array::from_fn(|piece| {
        let piece = &pieces[piece.min(pieces.len() - 1)];
        i64::from_ne_bytes([value(piece); LANES])
    });
    _mm256_setr_epi64x(a, b, c, d)
}

/// Shifts to the right; there is no such instruction for signed bytes.
#[target_feature(enable = "avx2")]
#[inline]
fn shifted<const BITS: i32>(values: __m256i) -> __m256i {
    let sign = _mm256_set1_epi8(i8::MIN);
    let bits = _mm256_srli_epi16::<BITS>(_mm256_xor_si256(values, sign));
    let bits = _mm256_and_si256(bits, _mm256_set1_epi8((u8::MAX >> BITS).cast_signed()));
    _mm256_sub_epi8(bits, _mm256_set1_epi8((0x80_u8 >> BITS).cast_signed()))
}

/// Changes up to two samples on each side of the selected lanes.
#[target_feature(enable = "avx2")]
#[inline]
fn sharpen(s: &mut Across, is_selected: __m256i, is_varied: __m256i) {
    // what turns samples into signed numbers around zero and back
    let sign = _mm256_set1_epi8(i8::MIN);
    let [p1, p0] = [_mm256_xor_si256(s[2], sign), _mm256_xor_si256(s[3], sign)];
    let [q0, q1] = [_mm256_xor_si256(s[4], sign), _mm256_xor_si256(s[5], sign)];
    let outer = _mm256_and_si256(_mm256_subs_epi8(p1, q1), is_varied);
    let step = _mm256_subs_epi8(q0, p0);
    // the same as with a single cut at the end, as all additions go in one direction
    let twice = _mm256_adds_epi8(_mm256_adds_epi8(outer, step), step);
    let value = _mm256_and_si256(_mm256_adds_epi8(twice, step), is_selected);
    let first = shifted::<3>(_mm256_adds_epi8(value, _mm256_set1_epi8(4)));
    let second = shifted::<3>(_mm256_adds_epi8(value, _mm256_set1_epi8(3)));
    let change = shifted::<1>(_mm256_add_epi8(first, _mm256_set1_epi8(1)));
    let change = _mm256_andnot_si256(is_varied, change);
    s[2] = _mm256_xor_si256(_mm256_adds_epi8(p1, change), sign);
    s[3] = _mm256_xor_si256(_mm256_adds_epi8(p0, second), sign);
    s[4] = _mm256_xor_si256(_mm256_subs_epi8(q0, first), sign);
    s[5] = _mm256_xor_si256(_mm256_subs_epi8(q1, change), sign);
}

/// Replaces the samples between the first and the last one by the means of `COUNT + 1` samples around each. Those out
/// of the range count as the ones at its ends, and the sample itself counts twice.
#[target_feature(enable = "avx2")]
#[inline]
fn means<const COUNT: usize>(s: &[__m256i; COUNT]) -> [__m256i; COUNT] {
    let zero = _mm256_setzero_si256();
    let (mut result, mut low, mut high) = (*s, *s, *s);
    for index in 0..COUNT {
        low[index] = _mm256_unpacklo_epi8(s[index], zero);
        high[index] = _mm256_unpackhi_epi8(s[index], zero);
    }
    let (low, high) = (means_of_words(&low), means_of_words(&high));
    for index in 1..COUNT - 1 {
        result[index] = _mm256_packus_epi16(low[index], high[index]);
    }
    result
}

/// The same for samples of 16 bits, whose sum is taken without sign.
#[target_feature(enable = "avx2")]
#[inline]
pub(super) fn means_of_words<const COUNT: usize>(s: &[__m256i; COUNT]) -> [__m256i; COUNT] {
    let (side, last) = (COUNT / 2 - 1, COUNT - 1);
    let mut means = *s;
    let mut sum = _mm256_set1_epi16(COUNT as i16 / 2);
    // the window around the second sample, which reaches over the end
    for index in 0..=2 * side {
        sum = _mm256_add_epi16(sum, s[(index + 1).saturating_sub(side)]);
    }
    for index in 1..last {
        let twice = _mm256_add_epi16(sum, s[index]);
        means[index] = if COUNT == SIDES {
            _mm256_srli_epi16::<3>(twice)
        } else {
            _mm256_srli_epi16::<4>(twice)
        };
        sum = _mm256_add_epi16(sum, s[(index + side + 1).min(last)]);
        sum = _mm256_sub_epi16(sum, s[index.saturating_sub(side)]);
    }
    means
}

/// Filters up to [`PIECES`] pieces.
#[target_feature(enable = "avx2")]
#[inline]
pub(super) fn filter_pieces(plane: &mut Area<'_, u8>, pieces: &[Piece], between: Between) {
    let mut near = load(plane, pieces, between, Part::Near);
    let before = near;
    let [p3, p2, p1, p0, q0, q1, q2, q3] = near;
    let next_to_edge = _mm256_max_epu8(distance(p1, p0), distance(q1, q0));
    let further = _mm256_max_epu8(
        _mm256_max_epu8(distance(p3, p2), distance(p2, p1)),
        _mm256_max_epu8(distance(q2, q1), distance(q3, q2)),
    );
    let step = distance(p0, q0);
    let low_bits = _mm256_set1_epi8(i8::MAX);
    let around = _mm256_and_si256(_mm256_srli_epi16::<1>(distance(p1, q1)), low_bits);
    let step = _mm256_adds_epu8(_mm256_adds_epu8(step, step), around);
    let is_filtered = _mm256_and_si256(
        is_within(
            _mm256_max_epu8(next_to_edge, further),
            by_piece(pieces, |piece| piece.strength.limit as u8),
        ),
        is_within(step, by_piece(pieces, |piece| piece.strength.edge_limit as u8)),
    );
    if is_nowhere(is_filtered) {
        return;
    }
    let is_calm = is_within(next_to_edge, by_piece(pieces, |piece| piece.strength.variance as u8));
    let is_varied = _mm256_xor_si256(is_calm, _mm256_set1_epi8(-1));
    let reaches = |size: TransformSize| by_piece(pieces, |piece| if piece.size >= size { u8::MAX } else { 0 });
    let is_flat = _mm256_and_si256(
        _mm256_and_si256(is_filtered, reaches(TransformSize::T8x8)),
        is_even([p3, p2, p1], p0, [q1, q2, q3], q0),
    );
    if is_nowhere(is_flat) {
        sharpen(&mut near, is_filtered, is_varied);
        return store(plane, pieces, between, Part::Near, 2, &near);
    }
    sharpen(&mut near, _mm256_andnot_si256(is_flat, is_filtered), is_varied);
    for (to, mean) in near.iter_mut().zip(means(&before)) {
        *to = _mm256_blendv_epi8(*to, mean, is_flat);
    }
    let may_be_wide = _mm256_and_si256(is_flat, reaches(TransformSize::T16x16));
    if is_nowhere(may_be_wide) {
        return store(plane, pieces, between, Part::Near, 1, &near);
    }
    let mut far = load(plane, pieces, between, Part::Far);
    let [p7, p6, p5, p4, q4, q5, q6, q7] = far;
    let is_wide = _mm256_and_si256(
        _mm256_and_si256(may_be_wide, is_even([p7, p6, p5], p0, [q5, q6, q7], q0)),
        is_even([p4; 3], p0, [q4; 3], q0),
    );
    if is_nowhere(is_wide) {
        return store(plane, pieces, between, Part::Near, 1, &near);
    }
    let [near_before, near_behind] = [[p3, p2, p1, p0], [q0, q1, q2, q3]];
    let mut all = [p7; 2 * REACH];
    all[..NEAR].copy_from_slice(&far[..NEAR]);
    all[NEAR..REACH].copy_from_slice(&near_before);
    all[REACH..REACH + NEAR].copy_from_slice(&near_behind);
    all[REACH + NEAR..].copy_from_slice(&far[NEAR..]);
    let means = means(&all);
    for index in 0..SIDES {
        near[index] = _mm256_blendv_epi8(near[index], means[NEAR + index], is_wide);
        let place = if index < NEAR { index } else { REACH + index };
        far[index] = _mm256_blendv_epi8(far[index], means[place], is_wide);
    }
    store(plane, pieces, between, Part::Far, 1, &far);
    store(plane, pieces, between, Part::Near, 0, &near);
}
