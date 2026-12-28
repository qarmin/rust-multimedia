//! Hadamard sums for two blocks of 8x8 samples at once on processors with AVX2.

use std::{
    arch::x86_64::{
        __m128i, __m256i, _mm_add_epi32, _mm_add_epi64, _mm_avg_epu8, _mm_cvtsi128_si32, _mm_loadl_epi64,
        _mm_loadu_si128, _mm_shuffle_epi32, _mm_unpackhi_epi64, _mm_unpacklo_epi64, _mm256_abs_epi16, _mm256_add_epi16,
        _mm256_add_epi32, _mm256_add_epi64, _mm256_avg_epu16, _mm256_castsi128_si256, _mm256_castsi256_si128,
        _mm256_cvtepu8_epi16, _mm256_extract_epi64, _mm256_extracti128_si256, _mm256_inserti128_si256,
        _mm256_loadu_si256, _mm256_madd_epi16, _mm256_max_epi16, _mm256_sad_epu8, _mm256_set1_epi16,
        _mm256_setzero_si256, _mm256_sub_epi16, _mm256_unpackhi_epi16, _mm256_unpackhi_epi32, _mm256_unpackhi_epi64,
        _mm256_unpacklo_epi16, _mm256_unpacklo_epi32, _mm256_unpacklo_epi64,
    },
    marker::PhantomData,
};

use super::{Block, SIDE};

/// Rows of two blocks, each in its own half.
type Rows = [__m256i; SIDE];

/// The first samples of a number of rows that are known to be there.
#[derive(Clone, Copy)]
struct Window<'a> {
    start: *const u8,
    stride: usize,
    /// Rows and samples in each that may be read.
    size: (usize, usize),
    lifetime: PhantomData<&'a [u8]>,
}

impl<'a> Window<'a> {
    fn new((samples, stride): Block<'a>, width: usize, height: usize) -> Self {
        let needed = (height - 1) * stride + width;
        assert!(samples.len() >= needed, "a block of samples is too short");
        Self {
            start: samples.as_ptr(),
            stride,
            size: (width, height),
            lifetime: PhantomData,
        }
    }

    /// Two times eight samples.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn pair(&self, first: (usize, usize), second: Option<(usize, usize)>) -> __m128i {
        let load = |(x, y): (usize, usize)| {
            debug_assert!(x + SIDE <= self.size.0 && y < self.size.1);
            // SAFETY: `new` checked the length for all rows and samples of the size, and callers stay inside of it
            unsafe { _mm_loadl_epi64(self.start.add(y * self.stride + x).cast()) }
        };
        let low = load(first);
        second.map_or(low, |second| _mm_unpacklo_epi64(low, load(second)))
    }

    /// Sixteen samples of the row `y` and as many of the row `below` it.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn two_rows(&self, y: usize, below: usize) -> __m256i {
        let load = |y: usize| {
            debug_assert!(2 * SIDE <= self.size.0 && y < self.size.1);
            // SAFETY: as above
            unsafe { _mm_loadu_si128(self.start.add(y * self.stride).cast()) }
        };
        _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(load(y)), load(y + below))
    }

    /// The samples of a register from `x` on.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn half_row(&self, x: usize, y: usize) -> __m256i {
        debug_assert!(x + REGISTER <= self.size.0 && y < self.size.1);
        // SAFETY: as above
        unsafe { _mm256_loadu_si256(self.start.add(y * self.stride + x).cast()) }
    }
}

/// Sums of the absolute differences of the four quadrants of blocks of 16x16 samples.
#[target_feature(enable = "avx2")]
pub(super) fn quadrant_sads(a: Block, b: Block) -> [u32; 4] {
    let (a, b) = (Window::new(a, 2 * SIDE, 2 * SIDE), Window::new(b, 2 * SIDE, 2 * SIDE));
    let mut sums = _mm256_setzero_si256();
    for y in 0..SIDE {
        sums = _mm256_add_epi64(sums, _mm256_sad_epu8(a.two_rows(y, SIDE), b.two_rows(y, SIDE)));
    }
    [
        _mm256_extract_epi64::<0>(sums) as u32,
        _mm256_extract_epi64::<1>(sums) as u32,
        _mm256_extract_epi64::<2>(sums) as u32,
        _mm256_extract_epi64::<3>(sums) as u32,
    ]
}

/// Rows between two looks at the limit.
const ROWS_AT_ONCE: usize = 8;
const REGISTER: usize = 32;

#[inline]
#[target_feature(enable = "avx2")]
fn sum_of_lanes(sums: __m256i) -> u32 {
    let sums = _mm_add_epi64(_mm256_castsi256_si128(sums), _mm256_extracti128_si256::<1>(sums));
    _mm_cvtsi128_si32(_mm_add_epi64(sums, _mm_unpackhi_epi64(sums, sums))) as u32
}

/// `sad` with AVX2.
#[target_feature(enable = "avx2")]
pub(super) fn sad(a: Block, b: Block, (width, height): (usize, usize), limit: u32) -> u32 {
    assert!(matches!(width, SIDE | 16 | REGISTER | 64) && height.is_multiple_of(ROWS_AT_ONCE));
    let (a, b) = (Window::new(a, width, height), Window::new(b, width, height));
    let mut sum = 0;
    for first in (0..height).step_by(ROWS_AT_ONCE) {
        let mut sums = _mm256_setzero_si256();
        for y in first..first + ROWS_AT_ONCE {
            let differences = match width {
                SIDE | 16 if y % 2 > 0 => continue,
                SIDE => {
                    let rows = |window: &Window| _mm256_castsi128_si256(window.pair((0, y), Some((0, y + 1))));
                    _mm256_sad_epu8(rows(&a), rows(&b))
                }
                16 => _mm256_sad_epu8(a.two_rows(y, 1), b.two_rows(y, 1)),
                REGISTER => _mm256_sad_epu8(a.half_row(0, y), b.half_row(0, y)),
                _ => _mm256_add_epi64(
                    _mm256_sad_epu8(a.half_row(0, y), b.half_row(0, y)),
                    _mm256_sad_epu8(a.half_row(REGISTER, y), b.half_row(REGISTER, y)),
                ),
            };
            sums = _mm256_add_epi64(sums, differences);
        }
        sum += sum_of_lanes(sums);
        if sum >= limit {
            break;
        }
    }
    sum
}

/// Halves of the transform of four rows; the sums and differences of its pairs are the transform.
#[inline]
#[target_feature(enable = "avx2")]
fn half_transform([a, b, c, d]: [__m256i; 4]) -> [__m256i; 4] {
    [
        _mm256_add_epi16(a, d),
        _mm256_add_epi16(b, c),
        _mm256_sub_epi16(a, d),
        _mm256_sub_epi16(b, c),
    ]
}

#[inline]
#[target_feature(enable = "avx2")]
fn transform(rows: [__m256i; 4]) -> [__m256i; 4] {
    let [a, b, c, d] = half_transform(rows);
    [
        _mm256_add_epi16(a, b),
        _mm256_add_epi16(c, d),
        _mm256_sub_epi16(a, b),
        _mm256_sub_epi16(c, d),
    ]
}

#[inline]
#[target_feature(enable = "avx2")]
fn transpose([a, b, c, d, e, f, g, h]: Rows) -> Rows {
    let (ac0, ac1) = (_mm256_unpacklo_epi16(a, b), _mm256_unpackhi_epi16(a, b));
    let (bd0, bd1) = (_mm256_unpacklo_epi16(c, d), _mm256_unpackhi_epi16(c, d));
    let (eg0, eg1) = (_mm256_unpacklo_epi16(e, f), _mm256_unpackhi_epi16(e, f));
    let (fh0, fh1) = (_mm256_unpacklo_epi16(g, h), _mm256_unpackhi_epi16(g, h));
    let (a0, a1) = (_mm256_unpacklo_epi32(ac0, bd0), _mm256_unpackhi_epi32(ac0, bd0));
    let (a2, a3) = (_mm256_unpacklo_epi32(ac1, bd1), _mm256_unpackhi_epi32(ac1, bd1));
    let (b0, b1) = (_mm256_unpacklo_epi32(eg0, fh0), _mm256_unpackhi_epi32(eg0, fh0));
    let (b2, b3) = (_mm256_unpacklo_epi32(eg1, fh1), _mm256_unpackhi_epi32(eg1, fh1));
    [
        _mm256_unpacklo_epi64(a0, b0),
        _mm256_unpackhi_epi64(a0, b0),
        _mm256_unpacklo_epi64(a1, b1),
        _mm256_unpackhi_epi64(a1, b1),
        _mm256_unpacklo_epi64(a2, b2),
        _mm256_unpackhi_epi64(a2, b2),
        _mm256_unpacklo_epi64(a3, b3),
        _mm256_unpackhi_epi64(a3, b3),
    ]
}

/// Half the sums of the magnitudes of the transforms of all 4x4 blocks, by lanes of 32 bits.
#[inline]
#[target_feature(enable = "avx2")]
fn magnitudes([a, b, c, d, e, f, g, h]: Rows) -> __m256i {
    let ([a, b, c, d], [e, f, g, h]) = (transform([a, b, c, d]), transform([e, f, g, h]));
    let [a, b, c, d, e, f, g, h] = transpose([a, b, c, d, e, f, g, h]);
    let mut sums = _mm256_setzero_si256();
    for rows in [[a, b, c, d], [e, f, g, h]] {
        let [a, b, c, d] = half_transform(rows);
        // the magnitudes of a sum and of a difference add up to twice the larger magnitude
        for (a, b) in [(a, b), (c, d)] {
            let larger = _mm256_max_epi16(_mm256_abs_epi16(a), _mm256_abs_epi16(b));
            sums = _mm256_add_epi16(sums, larger);
        }
    }
    // four magnitudes of at most 8 * 255 fit into 16 bits
    _mm256_madd_epi16(sums, _mm256_set1_epi16(1))
}

#[inline]
#[target_feature(enable = "avx2")]
fn total(sums: __m256i) -> u32 {
    let sums = _mm_add_epi32(_mm256_castsi256_si128(sums), _mm256_extracti128_si256::<1>(sums));
    let sums = _mm_add_epi32(sums, _mm_shuffle_epi32::<0b00_00_11_10>(sums));
    let sums = _mm_add_epi32(sums, _mm_shuffle_epi32::<0b00_00_00_01>(sums));
    _mm_cvtsi128_si32(sums) as u32
}

/// `satd` against a block, or against the rounded average of two.
#[target_feature(enable = "avx2")]
pub(super) fn satd(source: Block, first: Block, other: Option<Block>, (width, height): (usize, usize)) -> u32 {
    let source = Window::new(source, width, height);
    let first = Window::new(first, width, height);
    let other = other.map(|other| Window::new(other, width, height));
    // the second of two blocks lies to the right of the first one or, where they are narrow, below it
    let step = if width == SIDE { (0, SIDE) } else { (SIDE, 0) };
    let mut sums = _mm256_setzero_si256();
    for y in (0..height).step_by(SIDE + step.1) {
        for x in (0..width).step_by(SIDE + step.0) {
            let has_second = x + step.0 < width && y + step.1 < height;
            let mut rows = [_mm256_setzero_si256(); SIDE];
            for (index, row) in rows.iter_mut().enumerate() {
                let at = (x, y + index);
                let second = has_second.then_some((at.0 + step.0, at.1 + step.1));
                let mut samples = first.pair(at, second);
                if let Some(other) = &other {
                    samples = _mm_avg_epu8(samples, other.pair(at, second));
                }
                let source = _mm256_cvtepu8_epi16(source.pair(at, second));
                *row = _mm256_sub_epi16(source, _mm256_cvtepu8_epi16(samples));
            }
            sums = _mm256_add_epi32(sums, magnitudes(rows));
        }
    }
    total(sums)
}

/// Eight or sixteen samples of 10 bits from a place on, eight of them in the lower half, with eight others from another place above them.
#[inline]
#[target_feature(enable = "avx2")]
fn deep_pair((samples, stride): Block<'_, u16>, (x, y): (usize, usize), second: Option<usize>) -> __m256i {
    let start = y * stride + x;
    let Some(rows) = second else {
        let samples: &[u16; 2 * SIDE] = samples[start..].first_chunk().expect("a whole row");
        // SAFETY: the array has the size of the register
        return unsafe { _mm256_loadu_si256(samples.as_ptr().cast()) };
    };
    let half = |start: usize| {
        let samples: &[u16; SIDE] = samples[start..].first_chunk().expect("a whole row");
        // SAFETY: the array has the size of the register
        unsafe { _mm_loadu_si128(samples.as_ptr().cast()) }
    };
    _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(half(start)), half(start + rows * stride))
}

/// The same as `satd` for samples of 10 bits. The width is eight or a multiple of sixteen, and so is the height where the width is eight.
#[target_feature(enable = "avx2")]
pub(super) fn satd_deep(
    source: Block<u16>,
    first: Block<u16>,
    other: Option<Block<u16>>,
    (width, height): (usize, usize),
) -> u32 {
    // the second of two blocks lies below the first one where they are narrow
    let second = (width == SIDE).then_some(SIDE);
    let mut sums = _mm256_setzero_si256();
    for y in (0..height).step_by(SIDE + second.unwrap_or(0)) {
        for x in (0..width).step_by(2 * SIDE) {
            let mut rows = [_mm256_setzero_si256(); SIDE];
            for (index, row) in rows.iter_mut().enumerate() {
                let at = (x, y + index);
                let mut samples = deep_pair(first, at, second);
                if let Some(other) = other {
                    samples = _mm256_avg_epu16(samples, deep_pair(other, at, second));
                }
                *row = _mm256_sub_epi16(deep_pair(source, at, second), samples);
            }
            sums = _mm256_add_epi32(sums, magnitudes(rows));
        }
    }
    total(sums)
}

/// `differences_16x16` with AVX2.
#[target_feature(enable = "avx2")]
pub(super) fn differences_16x16(a: Block, b: Block) -> (i32, u32) {
    let (a, b) = (Window::new(a, 2 * SIDE, 2 * SIDE), Window::new(b, 2 * SIDE, 2 * SIDE));
    let (mut sums, mut squares) = (_mm256_setzero_si256(), _mm256_setzero_si256());
    for y in 0..2 * SIDE {
        let row = |window: &Window| _mm256_cvtepu8_epi16(window.pair((0, y), Some((SIDE, y))));
        let difference = _mm256_sub_epi16(row(&a), row(&b));
        sums = _mm256_add_epi16(sums, difference);
        squares = _mm256_add_epi32(squares, _mm256_madd_epi16(difference, difference));
    }
    // sixteen differences of a column fit into 16 bits
    let sum = total(_mm256_madd_epi16(sums, _mm256_set1_epi16(1))) as i32;
    (sum, total(squares))
}
