//! Decoded pictures with 8 or 16 bits for a sample.

#![expect(
    clippy::inline_always,
    reason = "the steps only become vector instructions when they end up in one loop"
)]

use wide::{i16x8, u8x16};

use super::{
    filter::{self, Between, Piece},
    filter_bytes,
    frame_filter::{Band, FrameFilter},
    header::{Format, Size},
    interpolation::{self, Rows, RowsMut},
    reconstruction::{self, Output, Residual},
    transform::Number,
};
#[cfg(target_arch = "x86_64")]
use super::{filter_avx2, filter_words_avx2, transform_avx2};
#[cfg(target_arch = "x86_64")]
use crate::decoders::common::simd::has_avx2;
use crate::decoders::common::{media::Plane, with_avx2};

/// Samples that are worked on at once.
pub(super) const LANES: usize = 8;
/// Taps of the filters between samples and the bits their sum has.
pub(super) const TAPS: usize = 8;
pub(super) const FILTER_BITS: u32 = 7;
pub(super) const FILTER_HALF: i32 = 1 << (FILTER_BITS - 1);
const SUPERBLOCK_SAMPLES: usize = 64;

pub(super) trait Sample: Copy + Default + Into<i32> + Send + Sync + 'static {
    /// Wide enough for the transforms at the bit depths of this type.
    type Number: Number;

    fn clamped(value: i32, max: i32) -> Self;
    fn widened(samples: &[Self; LANES]) -> i16x8;
    /// Of values that are in range, though those out of the range of `u8` are clamped.
    fn narrowed(values: i16x8) -> [Self; LANES];
    /// The sum of the sources, each multiplied by its tap.
    fn filtered(sources: [&[Self; LANES]; TAPS], taps: &[i16; TAPS], max: i32) -> [Self; LANES];
    /// Halves are rounded up.
    fn mean(self, other: Self) -> Self;
    /// Weighs samples that are `step` apart, from the ones at the start of the rows on.
    fn filter(from: Rows<'_, Self>, step: usize, taps: &[i16; TAPS], max: i32, to: &mut RowsMut<'_, Self>);
    /// Replaces samples by their mean with others.
    fn add_mean(from: Rows<'_, Self>, to: &mut RowsMut<'_, Self>);
    fn add_residual(residual: Residual<'_>, output: Output<'_, Self>);
    /// Filters up to `PIECES` pieces of edges that do not touch each other.
    fn filter_pieces(plane: &mut Area<'_, Self>, pieces: &[Piece], between: Between, bit_depth: u8);
    fn filter_plane(filter: &FrameFilter, plane: &mut PlaneBuffer<Self>, is_chroma: bool);
    /// Filters a row of superblocks and returns the rows above it that have changed.
    fn filter_band(filter: &FrameFilter, band: Band<'_, Self>) -> Vec<Self>;
    fn planes(samples: &Samples) -> Option<&Planes<Self>>;
    fn wrap(planes: Planes<Self>) -> Samples;
}

pub(super) type Planes<S> = [PlaneBuffer<S>; 3];

pub(super) enum Samples {
    Eight(Planes<u8>),
    Sixteen(Planes<u16>),
    /// Of a frame that nobody needs.
    Nothing,
}

impl Sample for u8 {
    type Number = i32;

    #[inline(always)]
    fn clamped(value: i32, _max: i32) -> Self {
        value.clamp(0, 255) as Self
    }

    #[inline(always)]
    fn widened(samples: &[Self; LANES]) -> i16x8 {
        let mut bytes = [0; 2 * LANES];
        bytes[..LANES].copy_from_slice(samples);
        i16x8::from_u8x16_low(u8x16::from(bytes))
    }

    #[inline(always)]
    fn narrowed(values: i16x8) -> [Self; LANES] {
        let bytes = u8x16::narrow_i16x8(values, values).to_array();
        std::array::from_fn(|lane| bytes[lane])
    }

    /// Samples moved to be around zero keep the sum within 16 bits, as the taps of a filter add up to 128.
    #[inline(always)]
    fn filtered(sources: [&[Self; LANES]; TAPS], taps: &[i16; TAPS], _max: i32) -> [Self; LANES] {
        const MIDDLE: i16x8 = i16x8::splat(128);
        let mut sum = i16x8::splat(FILTER_HALF as i16);
        for (source, &tap) in sources.iter().zip(taps) {
            sum += (Self::widened(source) - MIDDLE) * i16x8::splat(tap);
        }
        Self::narrowed((sum >> FILTER_BITS) + MIDDLE)
    }

    #[inline(always)]
    fn mean(self, other: Self) -> Self {
        ((u16::from(self) + u16::from(other) + 1) >> 1) as Self
    }

    fn filter(from: Rows<'_, Self>, step: usize, taps: &[i16; TAPS], max: i32, to: &mut RowsMut<'_, Self>) {
        #[cfg(target_arch = "x86_64")]
        if has_avx2() {
            // SAFETY: the processor was just asked for this feature.
            return unsafe { interpolation::avx2::filter(from, step, taps, to) };
        }
        interpolation::filter(from, step, taps, max, to);
    }

    fn add_mean(from: Rows<'_, Self>, to: &mut RowsMut<'_, Self>) {
        #[inline(always)]
        fn add(from: Rows<'_, u8>, to: &mut RowsMut<'_, u8>) {
            interpolation::add_mean(from, to);
        }
        with_avx2!(add(from: Rows<'_, u8>, to: &mut RowsMut<'_, u8>));
    }

    fn add_residual(residual: Residual<'_>, output: Output<'_, Self>) {
        #[inline(always)]
        fn add(residual: Residual<'_>, output: Output<'_, u8>) {
            reconstruction::add_residual(residual, output);
        }
        #[cfg(target_arch = "x86_64")]
        if residual.extent.magnitudes <= transform_avx2::NARROW_SUM && !residual.is_constant() && has_avx2() {
            // SAFETY: the processor was just asked for this feature.
            return unsafe { transform_avx2::add_residual(residual, output) };
        }
        with_avx2!(add(residual: Residual<'_>, output: Output<'_, u8>));
    }

    #[inline(always)]
    fn filter_pieces(plane: &mut Area<'_, Self>, pieces: &[Piece], between: Between, _bit_depth: u8) {
        #[cfg(target_arch = "x86_64")]
        if has_avx2() {
            // SAFETY: the processor was just asked for this feature.
            return unsafe { filter_avx2::filter_pieces(plane, pieces, between) };
        }
        filter_bytes::filter_pieces(plane, pieces, between);
    }

    fn filter_plane(filter: &FrameFilter, plane: &mut PlaneBuffer<Self>, is_chroma: bool) {
        #[inline(always)]
        fn run(filter: &FrameFilter, plane: &mut PlaneBuffer<u8>, is_chroma: bool) {
            filter.run(plane, is_chroma);
        }
        with_avx2!(run(filter: &FrameFilter, plane: &mut PlaneBuffer<u8>, is_chroma: bool));
    }

    fn filter_band(filter: &FrameFilter, band: Band<'_, Self>) -> Vec<Self> {
        #[inline(always)]
        fn run(filter: &FrameFilter, band: Band<'_, u8>) -> Vec<u8> {
            filter.run_band(band)
        }
        with_avx2!(run(filter: &FrameFilter, band: Band<'_, u8>) -> Vec<u8>)
    }

    fn planes(samples: &Samples) -> Option<&Planes<Self>> {
        match samples {
            Samples::Eight(planes) => Some(planes),
            Samples::Sixteen(_) | Samples::Nothing => None,
        }
    }

    fn wrap(planes: Planes<Self>) -> Samples {
        Samples::Eight(planes)
    }
}

impl Sample for u16 {
    type Number = i64;

    #[inline(always)]
    fn clamped(value: i32, max: i32) -> Self {
        value.clamp(0, max) as Self
    }

    #[inline(always)]
    fn widened(samples: &[Self; LANES]) -> i16x8 {
        i16x8::from(samples.map(|sample| sample as i16))
    }

    #[inline(always)]
    fn narrowed(values: i16x8) -> [Self; LANES] {
        values.to_array().map(|value| value as Self)
    }

    #[inline(always)]
    fn filtered(sources: [&[Self; LANES]; TAPS], taps: &[i16; TAPS], max: i32) -> [Self; LANES] {
        let mut sum = [FILTER_HALF; LANES];
        for (source, tap) in sources.iter().zip(taps) {
            for lane in 0..LANES {
                sum[lane] += i32::from(source[lane]) * i32::from(*tap);
            }
        }
        sum.map(|sum| Self::clamped(sum >> FILTER_BITS, max))
    }

    #[inline(always)]
    fn mean(self, other: Self) -> Self {
        ((u32::from(self) + u32::from(other) + 1) >> 1) as Self
    }

    fn filter(from: Rows<'_, Self>, step: usize, taps: &[i16; TAPS], max: i32, to: &mut RowsMut<'_, Self>) {
        #[cfg(target_arch = "x86_64")]
        if has_avx2() {
            // SAFETY: the processor was just asked for this feature.
            return unsafe { interpolation::avx2::filter_wide(from, step, taps, max, to) };
        }
        interpolation::filter(from, step, taps, max, to);
    }

    fn add_mean(from: Rows<'_, Self>, to: &mut RowsMut<'_, Self>) {
        #[inline(always)]
        fn add(from: Rows<'_, u16>, to: &mut RowsMut<'_, u16>) {
            interpolation::add_mean(from, to);
        }
        with_avx2!(add(from: Rows<'_, u16>, to: &mut RowsMut<'_, u16>));
    }

    fn add_residual(residual: Residual<'_>, output: Output<'_, Self>) {
        #[inline(always)]
        fn add(residual: Residual<'_>, output: Output<'_, u16>) {
            reconstruction::add_residual(residual, output);
        }
        #[cfg(target_arch = "x86_64")]
        if residual.extent.magnitudes <= transform_avx2::NARROW_SUM && !residual.is_constant() && has_avx2() {
            // SAFETY: the processor was just asked for this feature.
            return unsafe { transform_avx2::add_residual(residual, output) };
        }
        with_avx2!(add(residual: Residual<'_>, output: Output<'_, u16>));
    }

    #[inline(always)]
    fn filter_pieces(plane: &mut Area<'_, Self>, pieces: &[Piece], between: Between, bit_depth: u8) {
        #[cfg(target_arch = "x86_64")]
        if has_avx2() {
            for pieces in pieces.chunks(filter_words_avx2::PIECES) {
                // SAFETY: the processor was just asked for this feature.
                unsafe { filter_words_avx2::filter_pieces(plane, pieces, between, bit_depth) };
            }
            return;
        }
        filter::filter_pieces(plane, pieces, between, bit_depth);
    }

    fn filter_plane(filter: &FrameFilter, plane: &mut PlaneBuffer<Self>, is_chroma: bool) {
        #[inline(always)]
        fn run(filter: &FrameFilter, plane: &mut PlaneBuffer<u16>, is_chroma: bool) {
            filter.run(plane, is_chroma);
        }
        with_avx2!(run(filter: &FrameFilter, plane: &mut PlaneBuffer<u16>, is_chroma: bool));
    }

    fn filter_band(filter: &FrameFilter, band: Band<'_, Self>) -> Vec<Self> {
        #[inline(always)]
        fn run(filter: &FrameFilter, band: Band<'_, u16>) -> Vec<u16> {
            filter.run_band(band)
        }
        with_avx2!(run(filter: &FrameFilter, band: Band<'_, u16>) -> Vec<u16>)
    }

    fn planes(samples: &Samples) -> Option<&Planes<Self>> {
        match samples {
            Samples::Eight(_) | Samples::Nothing => None,
            Samples::Sixteen(planes) => Some(planes),
        }
    }

    fn wrap(planes: Planes<Self>) -> Samples {
        Samples::Sixteen(planes)
    }
}

#[derive(Clone)]
pub(super) struct PlaneBuffer<S> {
    /// Whole superblocks, so that blocks at the edges need no special care.
    pub(super) samples: Vec<S>,
    pub(super) stride: usize,
    /// The part that is shown.
    pub(super) width: usize,
    pub(super) height: usize,
}

/// Whole rows of a plane from `first_row` on.
pub(super) struct Area<'a, S> {
    pub(super) samples: &'a mut [S],
    pub(super) stride: usize,
    pub(super) first_row: usize,
}

impl<S: Sample> PlaneBuffer<S> {
    fn new(size: Size, [x, y]: [usize; 2], has_samples: bool) -> Self {
        let stride = size.width.next_multiple_of(SUPERBLOCK_SAMPLES) >> x;
        let rows = size.height.next_multiple_of(SUPERBLOCK_SAMPLES) >> y;
        let count = if has_samples { stride * rows } else { 0 };
        Self {
            samples: vec![S::default(); count],
            stride,
            width: (size.width + x) >> x,
            height: (size.height + y) >> y,
        }
    }

    fn cropped(&self) -> Vec<S> {
        let mut shown = Vec::with_capacity(self.width * self.height);
        for row in self.samples.chunks_exact(self.stride).take(self.height) {
            shown.extend_from_slice(&row[..self.width]);
        }
        shown
    }
}

/// Subsampling of a plane by its number.
pub(super) const fn subsampling(format: &Format, plane: usize) -> [usize; 2] {
    if plane == 0 { [0, 0] } else { format.subsampling }
}

pub(super) fn new_planes<S: Sample>(size: Size, format: &Format, has_samples: bool) -> Planes<S> {
    std::array::from_fn(|plane| PlaneBuffer::new(size, subsampling(format, plane), has_samples))
}

pub(super) struct Picture {
    pub(super) size: Size,
    pub(super) format: Format,
    pub(super) samples: Samples,
    /// Of the 8x8 units, see [`Knowledge`](super::knowledge::Knowledge). Empty when nobody asked.
    pub(super) known: Vec<bool>,
}

impl Picture {
    /// The samples that are shown.
    pub(super) fn crop(&self) -> [Plane; 3] {
        match &self.samples {
            Samples::Eight(planes) => planes.each_ref().map(|plane| Plane::U8(plane.cropped())),
            Samples::Sixteen(planes) => planes.each_ref().map(|plane| Plane::U16(plane.cropped())),
            Samples::Nothing => [const { Plane::U8(Vec::new()) }; 3],
        }
    }
}
