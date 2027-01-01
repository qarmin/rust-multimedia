//! Inverse PNG filters of several rows at once for `x86_64`. A row of Average or Paeth is a chain of dependent pixels that leaves
//! most of a processor idle, but rows of these filters come in runs. The rows of a run go through one register side by side:
//! each runs two pixels behind the one above it, whose finished pixels it needs.

#![allow(unsafe_code)]

use core::arch::x86_64::{
    __m128i, _mm_add_epi8, _mm_add_epi16, _mm_alignr_epi8, _mm_avg_epu8, _mm_blendv_epi8, _mm_castps_si128,
    _mm_castsi128_ps, _mm_cvtsi32_si128, _mm_cvtsi64_si128, _mm_loadl_epi64, _mm_loadu_si128, _mm_or_si128,
    _mm_packus_epi16, _mm_set1_epi8, _mm_setzero_si128, _mm_shuffle_epi8, _mm_shuffle_ps, _mm_slli_epi16,
    _mm_slli_si128, _mm_srli_epi16, _mm_srli_si128, _mm_storel_epi64, _mm_storeu_si128, _mm_sub_epi8,
    _mm_unpackhi_epi8, _mm_unpackhi_epi16, _mm_unpackhi_epi32, _mm_unpackhi_epi64, _mm_unpacklo_epi8,
    _mm_unpacklo_epi16, _mm_unpacklo_epi32, _mm_unpacklo_epi64, _mm_xor_si128,
};

use super::unfilter_x86::{Row, VECTOR, load_exact, paeth_bias, paeth_predictor, store_exact};

/// Rows of one byte per pixel that fit in a register of 16-bit lanes.
pub(super) const NARROW_ROWS: usize = 8;
/// Rows of pixels of four bytes that fit in a register.
pub(super) const WIDE_ROWS: usize = 4;
/// How many pixels a row is behind the one above it. With one pixel the step between the rows would lengthen the chain.
const LAG: usize = 2;
const PIXELS_PER_BLOCK: usize = 4;

/// Shuffles that spread pixels of three bytes to four and bring them together again.
const SPREAD: [u8; VECTOR] = [0, 1, 2, 0x80, 3, 4, 5, 0x80, 6, 7, 8, 0x80, 9, 10, 11, 0x80];
const JOIN: [u8; VECTOR] = [0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, 0x80, 0x80, 0x80, 0x80];

#[inline]
#[target_feature(enable = "sse4.1")]
fn load_shuffle(shuffle: &[u8; VECTOR]) -> __m128i {
    // SAFETY: the array has the size of a register.
    unsafe { _mm_loadu_si128(shuffle.as_ptr().cast()) }
}

/// The state of rows of Paeth in one register, the first row in the lowest lanes.
struct Chain {
    /// The pixels of this step and of the one before.
    last: __m128i,
    last_but_one: __m128i,
    up: __m128i,
}

impl Chain {
    #[inline]
    #[target_feature(enable = "sse4.1")]
    fn new() -> Self {
        let zero = _mm_setzero_si128();
        Self {
            last: zero,
            last_but_one: zero,
            up: zero,
        }
    }

    #[inline]
    #[target_feature(enable = "sse4.1")]
    fn step(&mut self, x: __m128i, up: __m128i) -> __m128i {
        let predictor = paeth_predictor(self.last, up, self.up, paeth_bias(up, self.up));
        let pixels = _mm_add_epi8(x, predictor);
        self.advance(pixels, up)
    }

    /// The lanes of `is_average` are rows of Average, the others of Paeth.
    #[inline]
    #[target_feature(enable = "sse4.1")]
    fn mixed_step(&mut self, x: __m128i, up: __m128i, is_average: __m128i) -> __m128i {
        let paeth = paeth_predictor(self.last, up, self.up, paeth_bias(up, self.up));
        let average = _mm_srli_epi16::<1>(_mm_add_epi16(self.last, up));
        let pixels = _mm_add_epi8(x, _mm_blendv_epi8(paeth, average, is_average));
        self.advance(pixels, up)
    }

    #[inline]
    #[target_feature(enable = "sse4.1")]
    fn advance(&mut self, pixels: __m128i, up: __m128i) -> __m128i {
        self.last_but_one = self.last;
        self.last = pixels;
        self.up = up;
        pixels
    }
}

/// Inverse Paeth of two rows of three or four bytes per pixel. `second.above` is not read, it is the output of `first`.
/// The rows are apart from their output and equally long.
#[target_feature(enable = "sse4.1")]
pub(super) fn paeth_pair<const BPP: usize>(first: &Row, second: &Row) {
    assert!(first.len == second.len && matches!(BPP, 3 | 4) && first.len.is_multiple_of(BPP));
    let pixels = first.len / BPP;
    let zero = _mm_setzero_si128();
    let mut chain = Chain::new();

    /// One pixel of each row that has one here.
    macro_rules! single {
        ($at:expr) => {{
            let at: usize = $at;
            let behind = at.checked_sub(LAG).filter(|&behind| behind < pixels);
            // SAFETY: pixels inside of the rows.
            unsafe {
                let (mut x, mut up) = (zero, zero);
                if at < pixels {
                    x = load_exact::<BPP>(first.filtered.add(at * BPP));
                    up = load_exact::<BPP>(first.above.add(at * BPP));
                }
                if let Some(behind) = behind {
                    x = _mm_unpacklo_epi32(x, load_exact::<BPP>(second.filtered.add(behind * BPP)));
                }
                let up = _mm_unpacklo_epi64(_mm_unpacklo_epi8(up, zero), chain.last_but_one);
                let done = chain.step(_mm_unpacklo_epi8(x, zero), up);
                let done = _mm_packus_epi16(done, done);
                if at < pixels {
                    store_exact::<BPP>(first.out.add(at * BPP), done);
                }
                if let Some(behind) = behind {
                    store_exact::<BPP>(second.out.add(behind * BPP), _mm_srli_si128::<4>(done));
                }
            }
        }};
    }

    let (spread, join) = (load_shuffle(&SPREAD), load_shuffle(&JOIN));
    let mut at = 0;
    while at < LAG {
        single!(at);
        at += 1;
    }
    while at * BPP + VECTOR <= first.len {
        // SAFETY: the bound of the loop; the second row is read and written before that place.
        let (mut x1, mut x2, mut up) = unsafe {
            (
                _mm_loadu_si128(first.filtered.add(at * BPP).cast()),
                _mm_loadu_si128(second.filtered.add((at - LAG) * BPP).cast()),
                _mm_loadu_si128(first.above.add(at * BPP).cast()),
            )
        };
        if BPP == 3 {
            x1 = _mm_shuffle_epi8(x1, spread);
            x2 = _mm_shuffle_epi8(x2, spread);
            up = _mm_shuffle_epi8(up, spread);
        }
        let (x01, x23) = (_mm_unpacklo_epi32(x1, x2), _mm_unpackhi_epi32(x1, x2));
        let (up01, up23) = (_mm_unpacklo_epi8(up, zero), _mm_unpackhi_epi8(up, zero));
        let p0 = chain.step(
            _mm_unpacklo_epi8(x01, zero),
            _mm_unpacklo_epi64(up01, chain.last_but_one),
        );
        let p1 = chain.step(
            _mm_unpackhi_epi8(x01, zero),
            _mm_alignr_epi8::<8>(chain.last_but_one, up01),
        );
        let p2 = chain.step(
            _mm_unpacklo_epi8(x23, zero),
            _mm_unpacklo_epi64(up23, chain.last_but_one),
        );
        let p3 = chain.step(
            _mm_unpackhi_epi8(x23, zero),
            _mm_alignr_epi8::<8>(chain.last_but_one, up23),
        );
        let p01 = _mm_castsi128_ps(_mm_packus_epi16(p0, p1));
        let p23 = _mm_castsi128_ps(_mm_packus_epi16(p2, p3));
        let mut out1 = _mm_castps_si128(_mm_shuffle_ps::<0b10_00_10_00>(p01, p23));
        let mut out2 = _mm_castps_si128(_mm_shuffle_ps::<0b11_01_11_01>(p01, p23));
        if BPP == 3 {
            out1 = _mm_shuffle_epi8(out1, join);
            out2 = _mm_shuffle_epi8(out2, join);
        }
        // SAFETY: as above.
        unsafe {
            _mm_storeu_si128(first.out.add(at * BPP).cast(), out1);
            _mm_storeu_si128(second.out.add((at - LAG) * BPP).cast(), out2);
        }
        at += PIXELS_PER_BLOCK;
    }
    while at < pixels + LAG {
        single!(at);
        at += 1;
    }
}

/// Inverse Average of up to [`WIDE_ROWS`] rows of three or four bytes per pixel, in bytes and with inverted pixels as in
/// [`average`](super::unfilter_x86::average). Only the first row reads `above`, the others follow each other. The rows are
/// apart from their output and equally long.
#[target_feature(enable = "sse4.1")]
pub(super) fn average_rows<const BPP: usize>(rows: &[Row]) {
    let Some(first) = rows.first() else { return };
    let len = first.len;
    assert!(rows.len() <= WIDE_ROWS && rows.iter().all(|row| row.len == len));
    assert!(matches!(BPP, 3 | 4) && len.is_multiple_of(BPP));
    let pixels = len / BPP;
    let ones = _mm_set1_epi8(-1);
    let (spread, join) = (load_shuffle(&SPREAD), load_shuffle(&JOIN));
    // rows that have not begun have zeros to the left
    let (mut last, mut last_but_one) = (ones, ones);

    /// The pixels of a step, inverted; `up` is the inverted pixel above the first row in the lowest lane.
    macro_rules! step {
        ($x:expr, $up:expr) => {{
            let done = _mm_sub_epi8(_mm_avg_epu8(last, $up), $x);
            last_but_one = last;
            last = done;
            done
        }};
    }
    macro_rules! single {
        ($at:expr) => {{
            let at: usize = $at;
            let mut lanes = [[0_u8; 4]; WIDE_ROWS];
            let mut up = [0_u8; 4];
            let place = |number: usize| at.checked_sub(number * LAG).filter(|&place| place < pixels);
            // SAFETY: pixels inside of the rows, and arrays with the size of a register.
            unsafe {
                for (number, (lane, row)) in lanes.iter_mut().zip(rows).enumerate() {
                    if let Some(place) = place(number) {
                        row.filtered
                            .add(place * BPP)
                            .copy_to_nonoverlapping(lane.as_mut_ptr(), BPP);
                    }
                }
                if at < pixels {
                    first.above.add(at * BPP).copy_to_nonoverlapping(up.as_mut_ptr(), BPP);
                }
                let up = _mm_cvtsi32_si128(!i32::from_le_bytes(up));
                let up = _mm_or_si128(_mm_slli_si128::<4>(last_but_one), up);
                let x = _mm_loadu_si128(lanes.as_ptr().cast());
                let mut done = step!(x, up);
                done = _mm_xor_si128(done, ones);
                _mm_storeu_si128(lanes.as_mut_ptr().cast(), done);
                for (number, (lane, row)) in lanes.iter().zip(rows).enumerate() {
                    if let Some(place) = place(number) {
                        row.out.add(place * BPP).copy_from_nonoverlapping(lane.as_ptr(), BPP);
                    }
                }
            }
        }};
    }

    let mut at = 0;
    let lead = (rows.len() - 1) * LAG;
    while at < lead {
        single!(at);
        at += 1;
    }
    while at * BPP + VECTOR <= len {
        let mut lines = [_mm_setzero_si128(); WIDE_ROWS];
        for (number, (line, row)) in lines.iter_mut().zip(rows).enumerate() {
            // SAFETY: the bound of the loop, and the later rows are read before that place.
            *line = unsafe { _mm_loadu_si128(row.filtered.add((at - number * LAG) * BPP).cast()) };
            if BPP == 3 {
                *line = _mm_shuffle_epi8(*line, spread);
            }
        }
        // SAFETY: as above.
        let mut up = unsafe { _mm_loadu_si128(first.above.add(at * BPP).cast()) };
        if BPP == 3 {
            up = _mm_shuffle_epi8(up, spread);
        }
        let up = _mm_xor_si128(up, ones);
        let [x0, x1, x2, x3] = transpose_pixels(lines);
        // the lowest lane takes the next pixel of the row above, the others the row that runs in front of them
        let p0 = step!(x0, _mm_alignr_epi8::<12>(last_but_one, _mm_slli_si128::<12>(up)));
        let p1 = step!(x1, _mm_alignr_epi8::<12>(last_but_one, _mm_slli_si128::<8>(up)));
        let p2 = step!(x2, _mm_alignr_epi8::<12>(last_but_one, _mm_slli_si128::<4>(up)));
        let p3 = step!(x3, _mm_alignr_epi8::<12>(last_but_one, up));
        let done = transpose_pixels([p0, p1, p2, p3]);
        for (number, (line, row)) in done.into_iter().zip(rows).enumerate() {
            let mut line = _mm_xor_si128(line, ones);
            if BPP == 3 {
                line = _mm_shuffle_epi8(line, join);
            }
            // SAFETY: as above.
            unsafe { _mm_storeu_si128(row.out.add((at - number * LAG) * BPP).cast(), line) };
        }
        at += PIXELS_PER_BLOCK;
    }
    while at < pixels + lead {
        single!(at);
        at += 1;
    }
}

/// Transposes 4x4 pixels of four bytes.
#[inline]
#[target_feature(enable = "sse4.1")]
fn transpose_pixels([a, b, c, d]: [__m128i; 4]) -> [__m128i; 4] {
    let (ab0, ab1) = (_mm_unpacklo_epi32(a, b), _mm_unpackhi_epi32(a, b));
    let (cd0, cd1) = (_mm_unpacklo_epi32(c, d), _mm_unpackhi_epi32(c, d));
    [
        _mm_unpacklo_epi64(ab0, cd0),
        _mm_unpackhi_epi64(ab0, cd0),
        _mm_unpacklo_epi64(ab1, cd1),
        _mm_unpackhi_epi64(ab1, cd1),
    ]
}

/// Transposes 8x8 bytes that come as pairs of interleaved lines; each register of the result has two lines of the other
/// direction.
#[inline]
#[target_feature(enable = "sse4.1")]
fn transpose(ab: __m128i, cd: __m128i, ef: __m128i, gh: __m128i) -> [__m128i; 4] {
    let (top0, top1) = (_mm_unpacklo_epi16(ab, cd), _mm_unpackhi_epi16(ab, cd));
    let (low0, low1) = (_mm_unpacklo_epi16(ef, gh), _mm_unpackhi_epi16(ef, gh));
    [
        _mm_unpacklo_epi32(top0, low0),
        _mm_unpackhi_epi32(top0, low0),
        _mm_unpacklo_epi32(top1, low1),
        _mm_unpackhi_epi32(top1, low1),
    ]
}

/// Interleaves the low bytes of 16-bit lanes whose high bytes are zero.
#[inline]
#[target_feature(enable = "sse4.1")]
fn interleave(a: __m128i, b: __m128i) -> __m128i {
    _mm_or_si128(a, _mm_slli_epi16::<8>(b))
}

/// Inverse Paeth of up to [`NARROW_ROWS`] rows of one byte per pixel, with `MIXED` inverse Average for the rows that
/// `is_average` names. Only the first row reads `above`, the others follow each other. The rows are apart from their output and
/// equally long.
#[target_feature(enable = "sse4.1")]
pub(super) fn narrow<const MIXED: bool>(rows: &[Row], is_average: [bool; NARROW_ROWS]) {
    let is_average = is_average.map(|is_average| if is_average { u16::MAX } else { 0 });
    // SAFETY: the array has the size of a register.
    let is_average = unsafe { _mm_loadu_si128(is_average.as_ptr().cast()) };
    let Some(first) = rows.first() else { return };
    let len = first.len;
    assert!(rows.len() <= NARROW_ROWS && rows.iter().all(|row| row.len == len));
    let zero = _mm_setzero_si128();
    let mut chain = Chain::new();

    macro_rules! advance {
        ($x:expr, $up:expr) => {
            if MIXED {
                chain.mixed_step($x, $up, is_average)
            } else {
                chain.step($x, $up)
            }
        };
    }
    macro_rules! single {
        ($at:expr) => {{
            let at: usize = $at;
            let mut lanes = [0_u16; NARROW_ROWS];
            let place = |number: usize| at.checked_sub(number * LAG).filter(|&place| place < len);
            // SAFETY: pixels inside of the rows, and arrays with the size of a register.
            unsafe {
                for (number, (lane, row)) in lanes.iter_mut().zip(rows).enumerate() {
                    if let Some(place) = place(number) {
                        *lane = u16::from(row.filtered.add(place).read());
                    }
                }
                let up = if at < len {
                    i64::from(first.above.add(at).read())
                } else {
                    0
                };
                let up = _mm_or_si128(_mm_slli_si128::<2>(chain.last_but_one), _mm_cvtsi64_si128(up));
                let done = advance!(_mm_loadu_si128(lanes.as_ptr().cast()), up);
                _mm_storeu_si128(lanes.as_mut_ptr().cast(), done);
                for (number, (lane, row)) in lanes.iter().zip(rows).enumerate() {
                    if let Some(place) = place(number) {
                        row.out.add(place).write(*lane as u8);
                    }
                }
            }
        }};
    }

    let mut at = 0;
    let lead = (rows.len() - 1) * LAG;
    while at < lead {
        single!(at);
        at += 1;
    }
    while at + NARROW_ROWS <= len {
        let mut lines = [zero; NARROW_ROWS];
        for (number, (line, row)) in lines.iter_mut().zip(rows).enumerate() {
            // SAFETY: eight bytes from `at` on are inside of the row, and the later rows begin before that.
            *line = unsafe { _mm_loadl_epi64(row.filtered.add(at - number * LAG).cast()) };
        }
        let [a, b, c, d, e, f, g, h] = lines;
        let [x01, x23, x45, x67] = transpose(
            _mm_unpacklo_epi8(a, b),
            _mm_unpacklo_epi8(c, d),
            _mm_unpacklo_epi8(e, f),
            _mm_unpacklo_epi8(g, h),
        );
        // SAFETY: as above.
        let up = unsafe { _mm_unpacklo_epi8(_mm_loadl_epi64(first.above.add(at).cast()), zero) };
        // the lowest lane takes the next sample of the row above, the others the row that runs in front of them
        macro_rules! step {
            ($x:expr, $to_top:literal) => {{
                let up = _mm_alignr_epi8::<14>(chain.last_but_one, _mm_slli_si128::<$to_top>(up));
                advance!($x, up)
            }};
        }
        let p0 = step!(_mm_unpacklo_epi8(x01, zero), 14);
        let p1 = step!(_mm_unpackhi_epi8(x01, zero), 12);
        let p2 = step!(_mm_unpacklo_epi8(x23, zero), 10);
        let p3 = step!(_mm_unpackhi_epi8(x23, zero), 8);
        let p4 = step!(_mm_unpacklo_epi8(x45, zero), 6);
        let p5 = step!(_mm_unpackhi_epi8(x45, zero), 4);
        let p6 = step!(_mm_unpacklo_epi8(x67, zero), 2);
        let p7 = step!(_mm_unpackhi_epi8(x67, zero), 0);
        let done = transpose(
            interleave(p0, p1),
            interleave(p2, p3),
            interleave(p4, p5),
            interleave(p6, p7),
        );
        for (number, row) in rows.iter().enumerate() {
            let pair = done[number / 2];
            let line = if number % 2 == 0 {
                pair
            } else {
                _mm_unpackhi_epi64(pair, pair)
            };
            // SAFETY: as above.
            unsafe { _mm_storel_epi64(row.out.add(at - number * LAG).cast(), line) };
        }
        at += NARROW_ROWS;
    }
    while at < len + lead {
        single!(at);
        at += 1;
    }
}
