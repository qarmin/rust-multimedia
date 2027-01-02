//! Pictures of whole macroblocks in 8 bits, and copying blocks out of them for motion compensation.

use super::Block;
#[cfg(any(feature = "mpeg2", feature = "mpeg4"))]
use crate::decoders::common::Shade;
use crate::decoders::common::{
    bytes::{Bytes, add_row, put_row},
    media::{self, Chroma, ColorInfo, Frame},
};

pub const MACROBLOCK: usize = 16;

#[derive(Clone, Default)]
pub struct Plane {
    pub samples: Vec<u8>,
    pub width: usize,
    pub height: usize,
}

impl Plane {
    #[inline]
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            samples: vec![0; width * height],
            width,
            height,
        }
    }

    /// Luma and both planes of chroma, which is half as wide and high, for this many macroblocks.
    #[cfg(feature = "mpeg4")]
    pub fn of_macroblocks((columns, rows): (usize, usize), has_samples: bool) -> [Self; 3] {
        let new = if has_samples { Self::new } else { Self::without_samples };
        [MACROBLOCK, MACROBLOCK / 2, MACROBLOCK / 2].map(|size| new(columns * size, rows * size))
    }

    /// Of a picture of which nothing is known.
    #[cfg(any(feature = "mpeg2", feature = "mpeg4"))]
    pub fn shaded(&self, shade: Shade) -> Self {
        Self {
            samples: vec![shade.sample(u8::BITS) as u8; self.width * self.height],
            ..*self
        }
    }

    /// Of a picture that is only checked.
    #[inline]
    pub const fn without_samples(width: usize, height: usize) -> Self {
        Self {
            samples: Vec::new(),
            width,
            height,
        }
    }

    /// The visible part.
    #[inline]
    pub fn cropped(&self, width: usize, height: usize) -> Vec<u8> {
        let rows = self.samples.chunks_exact(self.width.max(1)).take(height);
        let mut samples = Vec::with_capacity(width * rows.len());
        for row in rows {
            samples.extend_from_slice(&row[..width.min(row.len())]);
        }
        samples
    }

    /// Like [`Self::cropped`], without a copy if only lines are cut off.
    #[inline]
    pub fn into_cropped(mut self, width: usize, height: usize) -> Vec<u8> {
        if width != self.width {
            return self.cropped(width, height);
        }
        self.samples.truncate(width * height);
        self.samples
    }
}

/// Lines of a frame, or every other line of it for a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lines {
    Frame,
    Top,
    Bottom,
}

impl Lines {
    /// Line of the frame where these begin and the distance between two of them.
    #[inline]
    pub const fn layout(self) -> (usize, usize) {
        match self {
            Self::Frame => (0, 1),
            Self::Top => (0, 2),
            Self::Bottom => (1, 2),
        }
    }

    #[inline]
    pub const fn of_field(is_bottom: bool) -> Self {
        if is_bottom { Self::Bottom } else { Self::Top }
    }
}

/// Widest block with the samples that interpolation needs around it.
pub const PATCH: usize = 24;

/// Samples of a reference picture around a predicted block.
pub type Patch = [[u8; PATCH]; PATCH];

/// Copies `width` by `height` samples from (`x`, `y`) on, coordinates in the chosen lines. Outside the picture the
/// nearest sample of its edge counts, for a field that of the frame, as Xvid and ffmpeg have it.
#[inline]
pub fn fetch(plane: &Plane, lines: Lines, (x, y): (i32, i32), (width, height): (usize, usize), patch: &mut Patch) {
    let (first, step) = lines.layout();
    let last_line = plane.height as i32 - 1;
    let inside = usize::try_from(x).ok().filter(|x| x + width <= plane.width);
    for (row, out) in (y..).zip(patch.iter_mut().take(height)) {
        let line = (row * step as i32 + first as i32).clamp(0, last_line) as usize;
        let samples = &plane.samples[line * plane.width..(line + 1) * plane.width];
        if let Some(wide) = inside.and_then(|x| samples[x..].first_chunk::<PATCH>()) {
            *out = *wide;
        } else if let Some(x) = inside {
            out[..width].copy_from_slice(&samples[x..x + width]);
        } else {
            for (column, sample) in (x..).zip(&mut out[..width]) {
                *sample = samples[column.clamp(0, plane.width as i32 - 1) as usize];
            }
        }
    }
}

/// Part of a prediction that a block is written to.
pub struct Target<'t> {
    pub samples: &'t mut [u8],
    /// Samples between two lines of the block.
    pub stride: usize,
    /// Second of two predictions, whose mean counts.
    pub averages: bool,
}

impl Target<'_> {
    /// Puts the first 8 or all 16 samples.
    #[inline]
    pub fn put_row(&mut self, row: usize, values: &Row, width: usize) {
        let samples = &mut self.samples[row * self.stride..];
        if width == MACROBLOCK {
            self::put::<MACROBLOCK>(samples, values, self.averages);
        } else {
            self::put::<{ MACROBLOCK / 2 }>(samples, values, self.averages);
        }
    }
}

/// Samples of the widest block in one line.
pub type Row = [u8; MACROBLOCK];

#[inline]
fn put<const WIDTH: usize>(samples: &mut [u8], values: &Row, averages: bool) {
    let Some(samples) = samples.first_chunk_mut::<WIDTH>() else {
        return;
    };
    for (sample, &value) in samples.iter_mut().zip(values) {
        *sample = if averages { mean(*sample, value, 1) } else { value };
    }
}

#[inline]
const fn mean(a: u8, b: u8, up: u16) -> u8 {
    ((a as u16 + b as u16 + up) >> 1) as u8
}

/// A block to predict at half samples: 8 or 16 samples wide, up to 16 high.
#[derive(Clone, Copy)]
pub struct HalfSamples {
    /// The whole samples it begins at, counted in the chosen lines.
    pub position: (i32, i32),
    /// Whether it lies half a sample further to the right and below.
    pub fractions: (bool, bool),
    pub size: (usize, usize),
    /// Rounding control of MPEG-4.
    pub round_down: bool,
}

/// Predicts a block from `plane`; outside of it counts what [`fetch`] says.
#[inline]
pub fn predict_half(plane: &Plane, lines: Lines, block: &HalfSamples, target: &mut Target<'_>) {
    let ((x, y), (width, height)) = (block.position, block.size);
    let (first, step) = lines.layout();
    let inside = |at: i32, count: usize, size: usize| usize::try_from(at).ok().filter(|at| at + count < size);
    let lines_inside = plane.height.saturating_sub(first).div_ceil(step);
    if let (Some(x), Some(y)) = (inside(x, width, plane.width), inside(y, height, lines_inside)) {
        let start = (y * step + first) * plane.width + x;
        interpolate(&plane.samples[start..], step * plane.width, block, target);
    } else {
        let mut patch = [[0; PATCH]; PATCH];
        fetch(plane, lines, (x, y), (width + 1, height + 1), &mut patch);
        interpolate(patch.as_flattened(), PATCH, block, target);
    }
}

#[inline]
fn interpolate(samples: &[u8], stride: usize, block: &HalfSamples, target: &mut Target<'_>) {
    if block.size.0 == MACROBLOCK {
        interpolate_with::<MACROBLOCK>(samples, stride, block, target);
    } else {
        interpolate_with::<{ MACROBLOCK / 2 }>(samples, stride, block, target);
    }
}

#[inline]
fn interpolate_with<const WIDTH: usize>(samples: &[u8], stride: usize, block: &HalfSamples, target: &mut Target<'_>) {
    let four_rounding = if block.round_down { 1 } else { 2 };
    let mean = |a: Bytes, b: Bytes| if block.round_down { a.mean_down(b) } else { a.mean(b) };
    let mut rows = Rows {
        samples,
        stride,
        height: block.size.1,
        target,
    };
    match block.fractions {
        (false, false) => rows.put::<WIDTH>(0, 0, |[a, ..]| a),
        (true, false) => rows.put::<WIDTH>(0, 1, |[a, b, ..]| mean(a, b)),
        (false, true) => rows.put::<WIDTH>(stride, 0, |[a, _, c, _]| mean(a, c)),
        (true, true) => rows.put::<WIDTH>(stride, 1, |samples| Bytes::mean_of_four(samples, four_rounding)),
    }
}

struct Rows<'s, 't, 'o> {
    samples: &'s [u8],
    stride: usize,
    height: usize,
    target: &'o mut Target<'t>,
}

impl Rows<'_, '_, '_> {
    /// Writes what `value` makes of every sample, the one `right`, the one `below` and the one at both.
    #[expect(clippy::inline_always, reason = "each closure needs a loop of its own")]
    #[inline(always)]
    fn put<const WIDTH: usize>(&mut self, below: usize, right: usize, value: impl Fn([Bytes; 4]) -> Bytes) {
        let averages = self.target.averages;
        let out = self.target.samples.chunks_mut(self.target.stride);
        for (row, out) in out.take(self.height).enumerate() {
            let at = |offset: usize| self.samples.get(row * self.stride + offset..)?.first_chunk::<WIDTH>();
            let (Some(a), Some(b)) = (at(0), at(right)) else { return };
            let (Some(c), Some(d)) = (at(below), at(below + right)) else {
                return;
            };
            let Some(out) = out.first_chunk_mut::<WIDTH>() else {
                return;
            };
            let value = value([a, b, c, d].map(Bytes::load));
            if averages {
                value.mean(Bytes::load(out)).store(out);
            } else {
                value.store(out);
            }
        }
    }
}

/// Predicted samples of one macroblock.
pub struct Prediction {
    pub luma: [u8; MACROBLOCK * MACROBLOCK],
    /// Large enough for 4:2:2 and 4:4:4 too.
    pub chroma: [[u8; MACROBLOCK * MACROBLOCK]; 2],
}

impl Prediction {
    pub const EMPTY: Self = Self {
        luma: [0; MACROBLOCK * MACROBLOCK],
        chroma: [[0; MACROBLOCK * MACROBLOCK]; 2],
    };
}

/// Copies predicted samples of a macroblock into the picture; `width` samples in each line of both.
#[inline]
pub fn put_prediction(plane: &mut Plane, (x, y): (usize, usize), width: usize, samples: &[u8]) {
    put_lines(plane, (x, y), 1, width, samples);
}

/// Like [`put_prediction`], but into lines that are `step` lines of the picture apart.
#[inline]
pub fn put_lines(plane: &mut Plane, (x, y): (usize, usize), step: usize, width: usize, samples: &[u8]) {
    fn put<const WIDTH: usize>(plane: &mut [u8], stride: usize, samples: &[u8]) {
        for (line, values) in plane.chunks_mut(stride).zip(samples.as_chunks::<WIDTH>().0) {
            line[..WIDTH].copy_from_slice(values);
        }
    }
    let out = &mut plane.samples[y * plane.width + x..];
    let stride = step * plane.width;
    if width == MACROBLOCK {
        put::<MACROBLOCK>(out, stride, samples);
    } else {
        put::<{ MACROBLOCK / 2 }>(out, stride, samples);
    }
}

/// The rows of 8 samples in the picture that a block covers, with its values.
#[inline]
fn block_rows<'p>(
    plane: &'p mut Plane,
    (x, y): (usize, usize),
    step: usize,
    block: &'p Block,
) -> impl Iterator<Item = (&'p mut [u8; 8], &'p [i32; 8])> {
    let lines = plane.samples[y * plane.width + x..].chunks_mut(step * plane.width);
    lines.filter_map(|line| line.first_chunk_mut()).zip(block.as_chunks().0)
}

/// Writes a block, whose lines are `step` lines of the picture apart, as it is.
#[inline]
pub fn put_block(plane: &mut Plane, place: (usize, usize), step: usize, block: &Block) {
    for (samples, values) in block_rows(plane, place, step, block) {
        put_row(samples, values);
    }
}

/// Adds a block to the prediction that is already there.
#[inline]
pub fn add_block(plane: &mut Plane, place: (usize, usize), step: usize, block: &Block) {
    for (samples, values) in block_rows(plane, place, step, block) {
        add_row(samples, values);
    }
}

/// The visible part of a picture.
#[inline]
pub fn to_frame(planes: &[Plane; 3], size: (u32, u32), chroma: Chroma, color: ColorInfo) -> Frame {
    frame_of(planes.each_ref(), size, chroma, color, Plane::cropped)
}

/// Like [`to_frame`] for a picture that nothing refers to any more.
#[inline]
pub fn into_frame(planes: [Plane; 3], size: (u32, u32), chroma: Chroma, color: ColorInfo) -> Frame {
    frame_of(planes, size, chroma, color, Plane::into_cropped)
}

#[inline]
fn frame_of<P>(
    [luma, u, v]: [P; 3],
    (width, height): (u32, u32),
    chroma: Chroma,
    color: ColorInfo,
    crop: impl Fn(P, usize, usize) -> Vec<u8>,
) -> Frame {
    let chroma_size = chroma.plane_size(width, height);
    let crop = |plane: P, (width, height): (u32, u32)| media::Plane::U8(crop(plane, width as usize, height as usize));
    Frame {
        width,
        height,
        chroma,
        bit_depth: 8,
        color,
        pixel_aspect: None,
        pts: None,
        damaged: false,
        lost_blocks: None,
        planes: [crop(luma, (width, height)), crop(u, chroma_size), crop(v, chroma_size)],
        alpha: None,
    }
}
