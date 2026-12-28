//! AVX2 version of the filters for motion between samples, equivalent to `put_8tap_rust` and `prep_8tap_rust` in `rav1d::mc`. The block is cut into strips of 16 samples, narrower ones are filled up.

use core::{
    arch::x86_64::{
        __m128i, __m256i, _mm_cvtsi32_si128, _mm_loadu_si128, _mm_packus_epi16, _mm_storeu_si128, _mm256_add_epi32,
        _mm256_castsi256_si128, _mm256_cvtepu8_epi16, _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_madd_epi16,
        _mm256_max_epi16, _mm256_min_epi16, _mm256_packs_epi32, _mm256_set1_epi16, _mm256_set1_epi32,
        _mm256_setzero_si256, _mm256_sra_epi32, _mm256_storeu_si256, _mm256_sub_epi32, _mm256_unpackhi_epi16,
        _mm256_unpacklo_epi16,
    },
    mem::MaybeUninit,
};

use crate::decoders::av1::rav1d::{
    include::{
        common::bitdepth::{AsPrimitive, BitDepth},
        dav1d::picture::Rav1dPictureDataComponentOffset,
    },
    strided::Strided as _,
};

const LANES: usize = 16;
const TAPS: usize = 8;
/// Samples in front of the first one that the filter reads.
const BEFORE: isize = 3;
/// A strip that is filtered in both directions has these rows besides its own.
const EXTRA_ROWS: usize = TAPS - 1;
const MAX_HEIGHT: usize = 128;
const FILTER_BITS: u8 = 6;

/// A sample of a picture, 8 bits or up to 12 in 16.
pub(crate) trait Sample: Copy + From<u8> {
    /// # Safety
    ///
    /// The CPU must support AVX2.
    unsafe fn widen(samples: &[Self; LANES]) -> __m256i;

    /// For numbers that are in the range of the sample.
    ///
    /// # Safety
    ///
    /// The CPU must support AVX2.
    unsafe fn narrow(values: __m256i) -> [Self; LANES];
}

impl Sample for u8 {
    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn widen(samples: &[Self; LANES]) -> __m256i {
        // SAFETY: `samples` holds exactly 16 readable bytes.
        _mm256_cvtepu8_epi16(unsafe { _mm_loadu_si128(samples.as_ptr().cast::<__m128i>()) })
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn narrow(values: __m256i) -> [Self; LANES] {
        let mut samples = [0; LANES];
        let packed = _mm_packus_epi16(_mm256_castsi256_si128(values), _mm256_extracti128_si256::<1>(values));
        // SAFETY: `samples` holds exactly 16 writable bytes.
        unsafe { _mm_storeu_si128(samples.as_mut_ptr().cast::<__m128i>(), packed) };
        samples
    }
}

impl Sample for u16 {
    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn widen(samples: &[Self; LANES]) -> __m256i {
        // SAFETY: `samples` holds exactly 32 readable bytes.
        unsafe { _mm256_loadu_si256(samples.as_ptr().cast::<__m256i>()) }
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn narrow(values: __m256i) -> [Self; LANES] {
        let mut samples = [0; LANES];
        // SAFETY: `samples` holds exactly 32 writable bytes.
        unsafe { _mm256_storeu_si256(samples.as_mut_ptr().cast::<__m256i>(), values) };
        samples
    }
}

/// Copies one row of a strip: the widths of blocks are powers of two, and copies of a fixed size need no call.
#[inline(always)]
fn copy_row<T: Copy, const MARGIN: usize>(to: &mut [T], from: &[T], count: usize) {
    macro_rules! copy {
        ($($width:literal)*) => {
            match count {
                $($width => to[..$width + MARGIN].copy_from_slice(&from[..$width + MARGIN]),)*
                _ => to[..count + MARGIN].copy_from_slice(&from[..count + MARGIN]),
            }
        };
    }
    copy!(2 4 8 16);
}

/// The taps in pairs from the middle outwards, as the outer ones are often zero.
#[derive(Clone, Copy)]
struct Filter {
    pairs: [__m256i; TAPS / 2],
    count: usize,
}

impl Filter {
    #[inline]
    #[target_feature(enable = "avx2")]
    fn new(taps: [i8; TAPS]) -> Self {
        let mut pairs = [_mm256_setzero_si256(); TAPS / 2];
        let mut count = 0;
        for (index, pair) in pairs.iter_mut().enumerate() {
            let [first, second] = Self::rows(index).map(|row| taps[row]);
            if first != 0 || second != 0 {
                count = index + 1;
            }
            *pair = _mm256_set1_epi32(i32::from(second) << 16 | i32::from(first) & 0xFFFF);
        }
        Self { pairs, count }
    }

    /// Which taps belong to a pair.
    #[inline(always)]
    const fn rows(pair: usize) -> [usize; 2] {
        [TAPS / 2 - 1 - pair, TAPS / 2 + pair]
    }

    /// Sums of the products as 32 bits, in the order that `_mm256_packs_epi32` undoes.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn apply(&self, load: impl Fn(usize) -> __m256i) -> [__m256i; 2] {
        let mut sums = [_mm256_setzero_si256(); 2];
        for (index, &pair) in self.pairs[..self.count].iter().enumerate() {
            let [first, second] = Self::rows(index).map(&load);
            sums[0] = _mm256_add_epi32(sums[0], _mm256_madd_epi16(_mm256_unpacklo_epi16(first, second), pair));
            sums[1] = _mm256_add_epi32(sums[1], _mm256_madd_epi16(_mm256_unpackhi_epi16(first, second), pair));
        }
        sums
    }
}

/// `(sum + offset) >> shift - bias`, which has to fit into 16 bits.
#[derive(Clone, Copy)]
struct Rounding {
    offset: __m256i,
    shift: __m128i,
    bias: __m256i,
}

impl Rounding {
    #[inline]
    #[target_feature(enable = "avx2")]
    fn new(offset: i32, shift: u8, bias: i16) -> Self {
        Self {
            offset: _mm256_set1_epi32(offset),
            shift: _mm_cvtsi32_si128(shift.into()),
            bias: _mm256_set1_epi32(bias.into()),
        }
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    fn nearest(shift: u8, bias: i16) -> Self {
        Self::new((1 << shift) >> 1, shift, bias)
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    fn apply(self, sums: [__m256i; 2]) -> __m256i {
        let [low, high] = sums.map(|sum| {
            let shifted = _mm256_sra_epi32(_mm256_add_epi32(sum, self.offset), self.shift);
            _mm256_sub_epi32(shifted, self.bias)
        });
        _mm256_packs_epi32(low, high)
    }
}

/// Where the samples come from and how they are filtered; at least one of the filters is there.
struct Source<'a> {
    src: Rav1dPictureDataComponentOffset<'a>,
    horizontal: Option<[i8; TAPS]>,
    vertical: Option<[i8; TAPS]>,
}

/// Bits that the numbers between and behind the two filters lose, and what is subtracted in the end.
#[derive(Clone, Copy)]
struct Precision {
    /// Of the first filter if there are two.
    first: u8,
    /// Of the second filter if there are two.
    second: u8,
    /// Offset and shift of a filter over rows alone.
    horizontal: (i32, u8),
    vertical: u8,
    bias: i16,
}

/// Filters a block and hands out up to 16 samples at a time with their row and column.
#[inline]
#[target_feature(enable = "avx2")]
fn filter<BD: BitDepth>(
    source: &Source<'_>,
    (w, h): (usize, usize),
    precision: Precision,
    mut write: impl FnMut(usize, usize, __m256i),
) {
    let src = source.src;
    let stride = src.pixel_stride::<BD>();
    let load = |y: isize, x: usize, count: usize| {
        let row = (src + (y * stride + x as isize)).slice::<BD>(count);
        if let Some(row) = row.first_chunk() {
            // SAFETY: this function runs only with AVX2.
            return unsafe { BD::Pixel::widen(row) };
        }
        let mut padded = [BD::Pixel::from(0); LANES];
        copy_row::<_, 0>(&mut padded, &row, count);
        // SAFETY: this function runs only with AVX2.
        unsafe { BD::Pixel::widen(&padded) }
    };
    let filter_row = |filter: &Filter, y: isize, x: usize, count: usize| {
        let row = (src + (y * stride + x as isize - BEFORE)).slice::<BD>(count + EXTRA_ROWS);
        let mut padded = [BD::Pixel::from(0); LANES + EXTRA_ROWS];
        let row: &[BD::Pixel; LANES + EXTRA_ROWS] = if let Some(row) = row.first_chunk() {
            row
        } else {
            copy_row::<_, EXTRA_ROWS>(&mut padded, &row, count);
            &padded
        };
        filter.apply(|tap| {
            // SAFETY: this function runs only with AVX2.
            row[tap..]
                .first_chunk()
                .map_or(_mm256_setzero_si256(), |row| unsafe { BD::Pixel::widen(row) })
        })
    };
    let strips = (0..w).step_by(LANES).map(|x| (x, LANES.min(w - x)));
    match (source.horizontal, source.vertical) {
        (Some(taps), None) => {
            let filter = Filter::new(taps);
            let rounding = Rounding::new(precision.horizontal.0, precision.horizontal.1, precision.bias);
            for (x, count) in strips {
                for y in 0..h {
                    write(y, x, rounding.apply(filter_row(&filter, y as isize, x, count)));
                }
            }
        }
        (horizontal, Some(taps)) => {
            let vertical = Filter::new(taps);
            let shift = if horizontal.is_some() {
                precision.second
            } else {
                precision.vertical
            };
            let rounding = Rounding::nearest(shift, precision.bias);
            let horizontal = horizontal.map(|taps| Filter::new(taps));
            let between = Rounding::nearest(precision.first, 0);
            // most blocks are much lower, so that clearing it would take longer than filling what is needed
            let mut rows = [MaybeUninit::uninit(); MAX_HEIGHT + EXTRA_ROWS];
            let rows = &mut rows[..h + EXTRA_ROWS];
            for (x, count) in strips {
                for (y, row) in (-BEFORE..).zip(&mut *rows) {
                    row.write(match &horizontal {
                        Some(filter) => between.apply(filter_row(filter, y, x, count)),
                        None => load(y, x, count),
                    });
                }
                // SAFETY: the loop above has written every row.
                let rows: &[__m256i] = unsafe { rows.assume_init_ref() };
                for (y, rows) in rows.array_windows::<TAPS>().enumerate() {
                    write(y, x, rounding.apply(vertical.apply(|tap| rows[tap])));
                }
            }
        }
        (None, None) => {}
    }
}

#[inline]
#[target_feature(enable = "avx2")]
fn store(values: __m256i) -> [i16; LANES] {
    let mut lanes = [0; LANES];
    // SAFETY: `lanes` holds exactly 32 writable bytes.
    unsafe { _mm256_storeu_si256(lanes.as_mut_ptr().cast(), values) };
    lanes
}

/// Writes the prediction into the picture.
#[target_feature(enable = "avx2")]
pub(crate) fn put<BD: BitDepth>(
    dst: Rav1dPictureDataComponentOffset,
    src: Rav1dPictureDataComponentOffset,
    (w, h): (usize, usize),
    horizontal: Option<[i8; TAPS]>,
    vertical: Option<[i8; TAPS]>,
    bd: BD,
) {
    let source = Source {
        src,
        horizontal,
        vertical,
    };
    let intermediate_bits = bd.get_intermediate_bits();
    let precision = Precision {
        first: FILTER_BITS - intermediate_bits,
        second: FILTER_BITS + intermediate_bits,
        // rounded twice, as with a second filter
        horizontal: (32 + ((1 << (FILTER_BITS - intermediate_bits)) >> 1), FILTER_BITS),
        vertical: FILTER_BITS,
        bias: 0,
    };
    let largest = _mm256_set1_epi16(bd.bitdepth_max().as_::<i16>());
    let stride = dst.pixel_stride::<BD>();
    filter::<BD>(&source, (w, h), precision, |y, x, values| {
        let clipped = _mm256_min_epi16(_mm256_max_epi16(values, _mm256_setzero_si256()), largest);
        // SAFETY: this function runs only with AVX2.
        let samples = unsafe { BD::Pixel::narrow(clipped) };
        let count = LANES.min(w - x);
        let mut row = (dst + (y as isize * stride + x as isize)).slice_mut::<BD>(count);
        copy_row::<_, 0>(&mut row, &samples, count);
    });
}

/// Keeps the prediction with more precision for the average of two.
#[target_feature(enable = "avx2")]
pub(crate) fn prepare<BD: BitDepth>(
    tmp: &mut [i16],
    src: Rav1dPictureDataComponentOffset,
    (w, h): (usize, usize),
    horizontal: Option<[i8; TAPS]>,
    vertical: Option<[i8; TAPS]>,
    bd: BD,
) {
    let source = Source {
        src,
        horizontal,
        vertical,
    };
    let shift = FILTER_BITS - bd.get_intermediate_bits();
    let precision = Precision {
        first: shift,
        second: FILTER_BITS,
        horizontal: ((1 << shift) >> 1, shift),
        vertical: shift,
        bias: BD::PREP_BIAS,
    };
    let tmp = &mut tmp[..w * h];
    filter::<BD>(&source, (w, h), precision, |y, x, values| {
        copy_row::<_, 0>(&mut tmp[y * w + x..], &store(values), LANES.min(w - x));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::av1::rav1d::tables::dav1d_mc_subpel_filters;

    /// The largest predictions come from samples that are all or nothing, as the sign of each tap wants them.
    #[test]
    fn extreme_samples_fit_into_the_lanes() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }
        for (depth, intermediate_bits, bias) in [(8, 4, 0), (10, 4, 8192), (12, 2, 8192)] {
            for taps in dav1d_mc_subpel_filters.0.iter().flatten() {
                for flip in [false, true] {
                    let rows = taps.map(|tap| if (tap > 0) == flip { 0 } else { (1 << depth) - 1 });
                    let sum: i32 = rows
                        .iter()
                        .zip(taps)
                        .map(|(&row, &tap)| i32::from(row) * i32::from(tap))
                        .sum();
                    let shift = FILTER_BITS - intermediate_bits;
                    let first = (sum + ((1 << shift) >> 1)) >> shift;
                    // SAFETY: AVX2 support was checked above.
                    let lanes = unsafe { filter_rows(*taps, rows, shift, 0) };
                    assert_eq!(lanes.map(i32::from), [first; LANES]);

                    let rows = taps.map(|tap| if tap > 0 { first as i16 } else { 0 });
                    let sum: i32 = rows
                        .iter()
                        .zip(taps)
                        .map(|(&row, &tap)| i32::from(row) * i32::from(tap))
                        .sum();
                    let second = ((sum + 32) >> FILTER_BITS) - i32::from(bias);
                    // SAFETY: AVX2 support was checked above.
                    let lanes = unsafe { filter_rows(*taps, rows, FILTER_BITS, bias) };
                    assert_eq!(lanes.map(i32::from), [second; LANES]);
                }
            }
        }
    }

    #[target_feature(enable = "avx2")]
    fn filter_rows(taps: [i8; TAPS], rows: [i16; TAPS], shift: u8, bias: i16) -> [i16; LANES] {
        let sums = Filter::new(taps).apply(|tap| _mm256_set1_epi16(rows[tap]));
        store(Rounding::nearest(shift, bias).apply(sums))
    }
}
