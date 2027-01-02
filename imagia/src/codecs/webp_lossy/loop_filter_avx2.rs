//! The normal loop filter of a whole macroblock with AVX2: the 16 pixels of an edge of luma in the lower half of a register and 8 of U and 8 of V,
//! whose edge lies at the same place, in the upper one. The arithmetic is that of `loop_filter_sse2.rs`.

use core::arch::x86_64::{
    __m128i, __m256i, _mm256_add_epi16, _mm256_add_epi8, _mm256_adds_epi8, _mm256_adds_epu8, _mm256_and_si256, _mm256_andnot_si256, _mm256_avg_epu8, _mm256_castsi128_si256, _mm256_castsi256_si128, _mm256_cmpeq_epi8, _mm256_extracti128_si256, _mm256_max_epu8, _mm256_mulhi_epi16, _mm256_or_si256, _mm256_packs_epi16, _mm256_set1_epi16, _mm256_set1_epi8, _mm256_set_m128i, _mm256_setzero_si256, _mm256_shuffle_epi8, _mm256_srai_epi16, _mm256_srli_epi16, _mm256_sub_epi8, _mm256_subs_epi8, _mm256_subs_epu8, _mm256_unpackhi_epi8, _mm256_unpacklo_epi8, _mm256_xor_si256, _mm_castsi128_pd, _mm_loadl_epi64, _mm_loadu_si128, _mm_setr_epi32, _mm_setr_epi8, _mm_setzero_si128, _mm_storeh_pd, _mm_storel_epi64, _mm_storeu_si128, _mm_unpackhi_epi8, _mm_unpacklo_epi64, _mm_unpacklo_epi8,
};

use super::loop_filter::{EdgeKind, Limits};

/// p3 p2 p1 p0 q0 q1 q2 q3, one register each.
type Taps = [__m256i; 8];

/// The planes of a frame and where a macroblock begins in them.
pub(super) struct Target<'a> {
    pub(super) y: &'a mut [u8],
    pub(super) u: &'a mut [u8],
    pub(super) v: &'a mut [u8],
    pub(super) luma_at: usize,
    pub(super) luma_stride: usize,
    pub(super) chroma_at: usize,
    pub(super) chroma_stride: usize,
}

/// What is filtered of a macroblock, with the limits of its own edges and of those between its blocks.
#[derive(Clone, Copy)]
pub(super) struct Edges {
    pub(super) left: bool,
    pub(super) top: bool,
    pub(super) outer: Limits,
    pub(super) inner: Option<Limits>,
}

#[inline]
#[target_feature(enable = "avx2")]
fn splat(value: u8) -> __m256i {
    _mm256_set1_epi8(value.cast_signed())
}

#[inline]
#[target_feature(enable = "avx2")]
fn abs_diff(a: __m256i, b: __m256i) -> __m256i {
    _mm256_or_si256(_mm256_subs_epu8(a, b), _mm256_subs_epu8(b, a))
}

/// All ones in the lanes whose value is at most `limit`.
#[inline]
#[target_feature(enable = "avx2")]
fn at_most(value: __m256i, limit: u8) -> __m256i {
    _mm256_cmpeq_epi8(_mm256_subs_epu8(value, splat(limit)), _mm256_setzero_si256())
}

#[inline]
#[target_feature(enable = "avx2")]
fn flip(value: __m256i) -> __m256i {
    _mm256_xor_si256(value, splat(0x80))
}

/// Arithmetic shift right by 3 of signed bytes.
#[inline]
#[target_feature(enable = "avx2")]
fn shift3(value: __m256i) -> __m256i {
    let zero = _mm256_setzero_si256();
    let lo = _mm256_srai_epi16(_mm256_unpacklo_epi8(zero, value), 3 + 8);
    let hi = _mm256_srai_epi16(_mm256_unpackhi_epi8(zero, value), 3 + 8);
    _mm256_packs_epi16(lo, hi)
}

/// The lanes the specification filters: the edge difference within `edge_limit`, every step within `interior_limit`.
#[inline]
#[target_feature(enable = "avx2")]
fn filter_mask(t: &Taps, limits: Limits) -> __m256i {
    let [p3, p2, p1, p0, q0, q1, q2, q3] = *t;
    let steps = _mm256_max_epu8(
        _mm256_max_epu8(_mm256_max_epu8(abs_diff(p3, p2), abs_diff(p2, p1)), abs_diff(p1, p0)),
        _mm256_max_epu8(_mm256_max_epu8(abs_diff(q3, q2), abs_diff(q2, q1)), abs_diff(q1, q0)),
    );
    let half_outer = _mm256_srli_epi16(_mm256_and_si256(abs_diff(p1, q1), splat(0xFE)), 1);
    let inner = abs_diff(p0, q0);
    let edge = _mm256_adds_epu8(_mm256_adds_epu8(inner, inner), half_outer);
    _mm256_and_si256(at_most(steps, limits.interior_limit), at_most(edge, limits.edge_limit))
}

#[inline]
#[target_feature(enable = "avx2")]
fn not_high_variance(t: &Taps, threshold: u8) -> __m256i {
    at_most(_mm256_max_epu8(abs_diff(t[2], t[3]), abs_diff(t[5], t[4])), threshold)
}

/// `p += delta >> 7`, `q -= delta >> 7` for 16-bit halves of signed pixels, which end unsigned.
#[inline]
#[target_feature(enable = "avx2")]
fn update_pair(p: &mut __m256i, q: &mut __m256i, lo: __m256i, hi: __m256i) {
    let delta = _mm256_packs_epi16(_mm256_srai_epi16(lo, 7), _mm256_srai_epi16(hi, 7));
    *p = flip(_mm256_adds_epi8(*p, delta));
    *q = flip(_mm256_subs_epi8(*q, delta));
}

#[inline]
#[target_feature(enable = "avx2")]
fn macroblock_edge(t: &mut Taps, mask: __m256i, hev_threshold: u8) {
    let zero = _mm256_setzero_si256();
    let not_hev = not_high_variance(t, hev_threshold);
    let [_, mut p2, mut p1, mut p0, mut q0, mut q1, mut q2, _] = t.map(|x| flip(x));
    // beware of the order of the additions, for the saturation
    let q0_p0 = _mm256_subs_epi8(q0, p0);
    let base = _mm256_adds_epi8(
        q0_p0,
        _mm256_adds_epi8(q0_p0, _mm256_adds_epi8(_mm256_subs_epi8(p1, q1), q0_p0)),
    );
    let simple = _mm256_and_si256(base, _mm256_andnot_si256(not_hev, mask));
    p0 = _mm256_adds_epi8(p0, shift3(_mm256_adds_epi8(simple, splat(3))));
    q0 = _mm256_subs_epi8(q0, shift3(_mm256_adds_epi8(simple, splat(4))));
    let strong = _mm256_and_si256(base, _mm256_and_si256(not_hev, mask));
    let k9 = _mm256_set1_epi16(0x0900);
    let k63 = _mm256_set1_epi16(63);
    let f9_lo = _mm256_mulhi_epi16(_mm256_unpacklo_epi8(zero, strong), k9);
    let f9_hi = _mm256_mulhi_epi16(_mm256_unpackhi_epi8(zero, strong), k9);
    let (a9_lo, a9_hi) = (_mm256_add_epi16(f9_lo, k63), _mm256_add_epi16(f9_hi, k63));
    let (a18_lo, a18_hi) = (_mm256_add_epi16(a9_lo, f9_lo), _mm256_add_epi16(a9_hi, f9_hi));
    let (a27_lo, a27_hi) = (_mm256_add_epi16(a18_lo, f9_lo), _mm256_add_epi16(a18_hi, f9_hi));
    update_pair(&mut p2, &mut q2, a9_lo, a9_hi);
    update_pair(&mut p1, &mut q1, a18_lo, a18_hi);
    update_pair(&mut p0, &mut q0, a27_lo, a27_hi);
    t[1..7].copy_from_slice(&[p2, p1, p0, q0, q1, q2]);
}

#[inline]
#[target_feature(enable = "avx2")]
fn subblock_edge(t: &mut Taps, mask: __m256i, hev_threshold: u8) {
    let not_hev = not_high_variance(t, hev_threshold);
    let [_, _, mut p1, mut p0, mut q0, mut q1, _, _] = t.map(|x| flip(x));
    let q0_p0 = _mm256_subs_epi8(q0, p0);
    let outer = _mm256_andnot_si256(not_hev, _mm256_subs_epi8(p1, q1));
    let base = _mm256_and_si256(
        _mm256_adds_epi8(_mm256_adds_epi8(_mm256_adds_epi8(outer, q0_p0), q0_p0), q0_p0),
        mask,
    );
    let b = shift3(_mm256_adds_epi8(base, splat(3)));
    let a = shift3(_mm256_adds_epi8(base, splat(4)));
    p0 = flip(_mm256_adds_epi8(p0, b));
    q0 = flip(_mm256_subs_epi8(q0, a));
    // the signed (a + 1) >> 1
    let half = _mm256_and_si256(
        not_hev,
        _mm256_sub_epi8(_mm256_avg_epu8(_mm256_add_epi8(a, splat(0x80)), _mm256_setzero_si256()), splat(64)),
    );
    q1 = flip(_mm256_subs_epi8(q1, half));
    p1 = flip(_mm256_adds_epi8(p1, half));
    t[2..6].copy_from_slice(&[p1, p0, q0, q1]);
}


/// Filters one edge in the lanes of `lanes`.
#[inline]
#[target_feature(enable = "avx2")]
fn filter(t: &mut Taps, limits: Limits, lanes: __m256i) {
    let mask = _mm256_and_si256(filter_mask(t, limits), lanes);
    match limits.kind {
        EdgeKind::Macroblock => macroblock_edge(t, mask, limits.hev_threshold),
        EdgeKind::Subblock => subblock_edge(t, mask, limits.hev_threshold),
    }
}

/// Puts the bytes of registers that are `N / 2` apart next to each other. Four times with 16 registers swaps rows and columns.
#[inline]
#[target_feature(enable = "avx2")]
fn interleave<const N: usize>(registers: &mut [__m256i; N]) {
    let from = *registers;
    for i in 0..N / 2 {
        registers[2 * i] = _mm256_unpacklo_epi8(from[i], from[i + N / 2]);
        registers[2 * i + 1] = _mm256_unpackhi_epi8(from[i], from[i + N / 2]);
    }
}

/// Both halves of a register.
#[inline]
#[target_feature(enable = "avx2")]
fn halves(value: __m256i) -> [__m128i; 2] {
    [_mm256_castsi256_si128(value), _mm256_extracti128_si256::<1>(value)]
}

/// Four pixels in front of a macroblock, or above it, that an edge reads, as the first ones of [`Lines`].
const BEFORE: usize = 4;
/// The columns or rows of a macroblock behind those [`BEFORE`] it.
type Lines = [__m256i; BEFORE + 16];

/// Filters the edges between the lines of a macroblock: its own one, and those between its blocks, of which chroma has only the first.
#[inline]
#[target_feature(enable = "avx2")]
fn filter_lines(lines: &mut Lines, outer: Option<Limits>, inner: Option<Limits>) {
    let all = splat(0xFF);
    let luma = _mm256_set_m128i(_mm_setzero_si128(), _mm256_castsi256_si128(all));
    let mut edge = |first: usize, limits: Limits, lanes: __m256i| {
        let mut taps: Taps = [
            lines[first],
            lines[first + 1],
            lines[first + 2],
            lines[first + 3],
            lines[first + 4],
            lines[first + 5],
            lines[first + 6],
            lines[first + 7],
        ];
        filter(&mut taps, limits, lanes);
        lines[first + 1..first + 7].copy_from_slice(&taps[1..7]);
    };
    if let Some(outer) = outer {
        edge(0, outer, all);
    }
    if let Some(inner) = inner {
        edge(4, inner, all);
        edge(8, inner, luma);
        edge(12, inner, luma);
    }
}

/// Filters a macroblock in the order of the specification.
#[target_feature(enable = "avx2")]
pub(super) fn filter_macroblock(target: Target<'_>, edges: Edges) {
    let Target {
        y,
        u,
        v,
        luma_at,
        luma_stride,
        chroma_at,
        chroma_stride,
    } = target;
    let (left, above) = (if edges.left { BEFORE } else { 0 }, if edges.top { BEFORE } else { 0 });
    assert!(luma_at >= left + above * luma_stride && luma_at + 15 * luma_stride + 16 <= y.len());
    assert!(chroma_at >= left + above * chroma_stride);
    assert!(chroma_at + 7 * chroma_stride + 16 <= u.len().min(v.len()));
    let rows = Rows {
        y: y.as_mut_ptr().wrapping_add(luma_at),
        u: u.as_mut_ptr().wrapping_add(chroma_at),
        v: v.as_mut_ptr().wrapping_add(chroma_at),
        luma_stride,
        chroma_stride,
    };
    let (outer_left, outer_top) = (edges.left.then_some(edges.outer), edges.top.then_some(edges.outer));
    // SAFETY: the macroblock with the pixels on its left and above it, and 16 bytes from the start of every row of chroma, are in the planes by the
    // assertions.
    unsafe {
        match (outer_left, edges.inner) {
            (_, Some(inner)) => filter_columns(rows, outer_left, inner),
            (Some(outer), None) => filter_left_edge(rows, outer),
            (None, None) => {}
        }
        if outer_top.is_some() || edges.inner.is_some() {
            filter_rows(rows, outer_top, edges.inner);
        }
    }
}

/// The first pixels of the rows of a macroblock in each plane, and how far the rows are apart.
#[derive(Clone, Copy)]
struct Rows {
    y: *mut u8,
    u: *mut u8,
    v: *mut u8,
    luma_stride: usize,
    chroma_stride: usize,
}

impl Rows {
    /// Row `i` of 16 of luma.
    #[inline(always)]
    const fn luma(self, i: usize) -> *mut u8 {
        self.y.wrapping_add(i * self.luma_stride)
    }

    /// Row `i` of 16: the 8 of U and then the 8 of V.
    #[inline(always)]
    const fn chroma(self, i: usize) -> *mut u8 {
        (if i < 8 { self.u } else { self.v }).wrapping_add(i % 8 * self.chroma_stride)
    }

    /// The same from so many bytes further on the left.
    const fn from_left(self, bytes: usize) -> Self {
        Self {
            y: self.y.wrapping_sub(bytes),
            u: self.u.wrapping_sub(bytes),
            v: self.v.wrapping_sub(bytes),
            ..self
        }
    }
}

/// Only the edge to the macroblock on the left.
///
/// # Safety
/// The 4 pixels on both sides of the edge are in the planes.
#[target_feature(enable = "avx2")]
unsafe fn filter_left_edge(rows: Rows, outer: Limits) {
    let rows = rows.from_left(BEFORE);
    let mut taps: Taps = [_mm256_setzero_si256(); 8];
    for (i, pair) in taps.iter_mut().enumerate() {
        // SAFETY: 8 pixels around the edge in rows `i` and `i + 8`.
        let load = |i: usize| unsafe {
            _mm256_set_m128i(_mm_loadl_epi64(rows.chroma(i).cast()), _mm_loadl_epi64(rows.luma(i).cast()))
        };
        *pair = _mm256_unpacklo_epi8(load(i), load(i + 8));
    }
    for _ in 0..3 {
        interleave(&mut taps);
    }
    filter(&mut taps, outer, splat(0xFF));
    for _ in 0..3 {
        interleave(&mut taps);
    }
    for (i, &pair) in taps.iter().enumerate() {
        let [luma, chroma] = halves(pair);
        // SAFETY: the 8 pixels that were loaded from rows `2 * i` and `2 * i + 1`.
        unsafe {
            _mm_storel_epi64(rows.luma(2 * i).cast(), luma);
            _mm_storeh_pd(rows.luma(2 * i + 1).cast(), _mm_castsi128_pd(luma));
            _mm_storel_epi64(rows.chroma(2 * i).cast(), chroma);
            _mm_storeh_pd(rows.chroma(2 * i + 1).cast(), _mm_castsi128_pd(chroma));
        }
    }
}

/// The edges between columns.
///
/// # Safety
/// The macroblock is in the planes, with the 4 pixels on its left for `outer`, and so are 16 pixels from the first one of every row of chroma.
#[target_feature(enable = "avx2")]
unsafe fn filter_columns(rows: Rows, outer: Option<Limits>, inner: Limits) {
    let zero = _mm256_setzero_si256();
    let mut lines: Lines = [zero; BEFORE + 16];
    // 16 columns are swapped at once, with those on the left the last 4 follow on their own
    let first = if outer.is_some() { 0 } else { BEFORE };
    let window = rows.from_left(BEFORE - first);
    let mut block = [zero; 16];
    for (i, row) in block.iter_mut().enumerate() {
        // SAFETY: 16 pixels from the first one of the window.
        *row = unsafe {
            _mm256_set_m128i(_mm_loadu_si128(window.chroma(i).cast()), _mm_loadu_si128(window.luma(i).cast()))
        };
    }
    for _ in 0..4 {
        interleave(&mut block);
    }
    lines[first..first + 16].copy_from_slice(&block);
    if first == 0 {
        let by_column = _mm256_castsi128_si256(_mm_setr_epi8(0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15));
        let mut last = [zero; 4];
        for (i, four_rows) in last.iter_mut().enumerate() {
            // SAFETY: the last 4 pixels of a row of luma.
            let load = |i: usize| unsafe { rows.luma(i).add(12).cast::<i32>().read_unaligned() };
            let pixels = _mm_setr_epi32(load(i), load(i + 4), load(i + 8), load(i + 12));
            *four_rows = _mm256_shuffle_epi8(_mm256_castsi128_si256(pixels), by_column);
        }
        interleave(&mut last);
        interleave(&mut last);
        lines[16..].copy_from_slice(&last);
    }
    filter_lines(&mut lines, outer, Some(inner));

    block.copy_from_slice(&lines[first..first + 16]);
    for _ in 0..4 {
        interleave(&mut block);
    }
    for (i, &row) in block.iter().enumerate() {
        let [luma, chroma] = halves(row);
        // SAFETY: the pixels that were loaded. Those of chroma behind the macroblock are unchanged, and when they are the first ones of the next
        // row, that is stored after this one.
        unsafe {
            _mm_storeu_si128(window.luma(i).cast(), luma);
            _mm_storeu_si128(window.chroma(i).cast(), chroma);
        }
    }
    if first == 0 {
        // the last edge changes two more columns
        let (a, b) = (_mm256_castsi256_si128(lines[16]), _mm256_castsi256_si128(lines[17]));
        let mut pairs = [[0_u8; 2]; 16];
        // SAFETY: two unaligned stores that fill `pairs`.
        unsafe {
            _mm_storeu_si128(pairs.as_mut_ptr().cast(), _mm_unpacklo_epi8(a, b));
            _mm_storeu_si128(pairs.as_mut_ptr().add(8).cast(), _mm_unpackhi_epi8(a, b));
        }
        for (i, pair) in pairs.into_iter().enumerate() {
            // SAFETY: two pixels of a row of luma.
            unsafe { rows.luma(i).add(12).cast::<[u8; 2]>().write(pair) }
        }
    }
}

/// The edges between rows.
///
/// # Safety
/// The macroblock is in the planes, with the 4 rows above it for `outer`.
#[target_feature(enable = "avx2")]
unsafe fn filter_rows(rows: Rows, outer: Option<Limits>, inner: Option<Limits>) {
    let luma = |line: usize| rows.y.wrapping_sub(BEFORE * rows.luma_stride).wrapping_add(line * rows.luma_stride);
    let chroma = |plane: *mut u8, line: usize| {
        plane
            .wrapping_sub(BEFORE * rows.chroma_stride)
            .wrapping_add(line * rows.chroma_stride)
    };
    // SAFETY: a row of the macroblock or one above it, which are only asked for with `outer`, and the same below.
    let load_luma = |line: usize| unsafe { _mm_loadu_si128(luma(line).cast()) };
    let load = |line: usize| {
        // SAFETY: as above.
        let (u, v) = unsafe {
            (
                _mm_loadl_epi64(chroma(rows.u, line).cast()),
                _mm_loadl_epi64(chroma(rows.v, line).cast()),
            )
        };
        _mm256_set_m128i(_mm_unpacklo_epi64(u, v), load_luma(line))
    };
    // SAFETY: as above.
    let store_luma = |line: usize, value: __m256i| unsafe {
        _mm_storeu_si128(luma(line).cast(), _mm256_castsi256_si128(value));
    };
    let store = |line: usize, value: __m256i| {
        store_luma(line, value);
        let pair = _mm256_extracti128_si256::<1>(value);
        // SAFETY: as above.
        unsafe {
            _mm_storel_epi64(chroma(rows.u, line).cast(), pair);
            _mm_storeh_pd(chroma(rows.v, line).cast(), _mm_castsi128_pd(pair));
        }
    };

    // in loops of a fixed length, which the compiler unrolls; rows that no edge changes are stored as well where that makes one
    let mut lines: Lines = [_mm256_setzero_si256(); BEFORE + 16];
    if outer.is_some() {
        for line in 0..BEFORE {
            lines[line] = load(line);
        }
    }
    for line in BEFORE..BEFORE + 4 {
        lines[line] = load(line);
    }
    if inner.is_some() {
        for line in BEFORE + 4..BEFORE + 8 {
            lines[line] = load(line);
        }
        for line in BEFORE + 8..BEFORE + 16 {
            lines[line] = _mm256_castsi128_si256(load_luma(line));
        }
    }
    filter_lines(&mut lines, outer, inner);
    if outer.is_some() {
        for line in 1..BEFORE {
            store(line, lines[line]);
        }
    }
    for line in BEFORE..BEFORE + 4 {
        store(line, lines[line]);
    }
    if inner.is_some() {
        for line in BEFORE + 4..BEFORE + 6 {
            store(line, lines[line]);
        }
        for line in BEFORE + 6..BEFORE + 14 {
            store_luma(line, lines[line]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{codecs::webp_lossy::loop_filter, prelude::*};

    const COLUMNS: usize = 3;
    const LUMA_STRIDE: usize = 16 * COLUMNS;
    const CHROMA_STRIDE: usize = 8 * COLUMNS;

    /// Pixels close enough to all of their neighbours that the filters fire, with now and then a jump.
    fn plane(seed: u32, len: usize) -> Vec<u8> {
        let mut state = seed.wrapping_mul(2_654_435_761).max(1);
        let middle = [3, 128, 250][seed as usize % 3];
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let step = if state % 97 == 0 { 90 } else { 2 + seed as i32 % 9 };
                (middle + (state >> 8) as i32 % (2 * step + 1) - step).clamp(0, 255) as u8
            })
            .collect()
    }

    fn edge_by_edge([y, u, v]: [&mut Vec<u8>; 3], [mbx, mby]: [usize; 2], edges: Edges) {
        let at = mby * 16 * LUMA_STRIDE + mbx * 16;
        let chroma_at = mby * 8 * CHROMA_STRIDE + mbx * 8;
        if edges.left {
            loop_filter::vertical_edge_luma(edges.outer, y, at, LUMA_STRIDE);
            loop_filter::vertical_edge_chroma(edges.outer, u, v, chroma_at, CHROMA_STRIDE);
        }
        if let Some(inner) = edges.inner {
            for x in [4, 8, 12] {
                loop_filter::vertical_edge_luma(inner, y, at + x, LUMA_STRIDE);
            }
            loop_filter::vertical_edge_chroma(inner, u, v, chroma_at + 4, CHROMA_STRIDE);
        }
        if edges.top {
            loop_filter::horizontal_edge_luma(edges.outer, y, at, LUMA_STRIDE);
            loop_filter::horizontal_edge_chroma(edges.outer, u, v, chroma_at, CHROMA_STRIDE);
        }
        if let Some(inner) = edges.inner {
            for row in [4, 8, 12] {
                loop_filter::horizontal_edge_luma(inner, y, at + row * LUMA_STRIDE, LUMA_STRIDE);
            }
            loop_filter::horizontal_edge_chroma(inner, u, v, chroma_at + 4 * CHROMA_STRIDE, CHROMA_STRIDE);
        }
    }

    #[test]
    fn a_macroblock_is_filtered_like_edge_by_edge() {
        if !crate::cpu::cpu_has!("avx2") {
            return;
        }
        for seed in 1..200 {
            let [mbx, mby] = [seed as usize % COLUMNS, seed as usize / COLUMNS % COLUMNS];
            let limits = |kind, edge_limit| Limits {
                kind,
                hev_threshold: seed as u8 % 3,
                interior_limit: 4 + seed as u8 % 50,
                edge_limit,
            };
            let edges = Edges {
                left: mbx > 0,
                top: mby > 0,
                outer: limits(EdgeKind::Macroblock, 60 + seed as u8 / 2),
                inner: (seed % 5 != 0).then(|| limits(EdgeKind::Subblock, 40 + seed as u8 / 2)),
            };
            let luma = plane(seed, LUMA_STRIDE * 16 * COLUMNS);
            let chroma = |offset: u32| plane(seed + offset, CHROMA_STRIDE * 8 * COLUMNS + 8);
            let (mut y, mut u, mut v) = (luma.clone(), chroma(1000), chroma(2000));
            let (mut slow_y, mut slow_u, mut slow_v) = (luma, u.clone(), v.clone());
            let target = Target {
                y: &mut y,
                u: &mut u,
                v: &mut v,
                luma_at: mby * 16 * LUMA_STRIDE + mbx * 16,
                luma_stride: LUMA_STRIDE,
                chroma_at: mby * 8 * CHROMA_STRIDE + mbx * 8,
                chroma_stride: CHROMA_STRIDE,
            };
            // SAFETY: AVX2 was detected on this processor.
            unsafe { filter_macroblock(target, edges) }
            edge_by_edge([&mut slow_y, &mut slow_u, &mut slow_v], [mbx, mby], edges);
            assert!(y == slow_y, "luma, seed {seed}");
            assert!(u == slow_u && v == slow_v, "chroma, seed {seed}");
        }
    }
}
