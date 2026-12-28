//! Pictures padded to whole superblocks, as the decoder keeps them.

use std::ops::Range;

use crate::encoders::{
    common::{Frame, steady::View},
    vp9::pixel::Pixel,
};

const SUPERBLOCK_SAMPLES: usize = 64;

#[derive(Clone)]
pub struct Plane<S> {
    pub samples: Vec<S>,
    pub stride: usize,
    /// The part that is shown.
    pub width: usize,
    pub height: usize,
}

impl<S: Pixel> Plane<S> {
    pub fn new(width: usize, height: usize, shift: usize) -> Self {
        let stride = width.next_multiple_of(SUPERBLOCK_SAMPLES) >> shift;
        let rows = height.next_multiple_of(SUPERBLOCK_SAMPLES) >> shift;
        Self {
            samples: vec![S::default(); stride * rows],
            stride,
            width: (width + shift) >> shift,
            height: (height + shift) >> shift,
        }
    }

    /// All samples, with those that fill the last superblocks.
    pub fn view(&self) -> View<'_, S> {
        View {
            samples: &self.samples,
            stride: self.stride,
            width: self.stride,
            height: self.samples.len() / self.stride,
        }
    }
}

/// Of rows of at most 4096 samples, whose sums fit.
fn row_error<S: Pixel>(a: &[S], b: &[S]) -> u64 {
    let square = |(&a, &b): (&S, &S)| (a.into() - b.into()).unsigned_abs().pow(2);
    a.iter().zip(b).map(square).sum::<u32>().into()
}

#[derive(Clone)]
pub struct Picture<S> {
    pub planes: [Plane<S>; 3],
}

impl<S: Pixel> Picture<S> {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            planes: [
                Plane::new(width, height, 0),
                Plane::new(width, height, 1),
                Plane::new(width, height, 1),
            ],
        }
    }

    /// The frame with its last column and row repeated to fill the padded planes.
    pub fn from_frame(frame: &Frame<S>) -> Self {
        let mut picture = Self::new(frame.width as usize, frame.height as usize);
        for (plane, source) in picture.planes.iter_mut().zip(&frame.planes) {
            let rows = plane.samples.len() / plane.stride;
            for y in 0..rows {
                let from = y.min(plane.height - 1) * plane.width;
                for x in 0..plane.stride {
                    plane.samples[y * plane.stride + x] = source[from + x.min(plane.width - 1)];
                }
            }
        }
        picture
    }

    /// Takes over columns of samples of the luma plane and what belongs to them in the others.
    pub fn copy_columns(&mut self, other: &Self, columns: Range<usize>) {
        for (index, (to, from)) in self.planes.iter_mut().zip(&other.planes).enumerate() {
            let shift = usize::from(index > 0);
            let columns = columns.start >> shift..columns.end >> shift;
            for (to, from) in to.samples.chunks_mut(to.stride).zip(from.samples.chunks(from.stride)) {
                to[columns.clone()].copy_from_slice(&from[columns.clone()]);
            }
        }
    }

    /// Over the visible part of all planes.
    pub fn squared_error(&self, other: &Self) -> u64 {
        fn row<S>(plane: &Plane<S>, y: usize) -> &[S] {
            &plane.samples[y * plane.stride..][..plane.width]
        }
        self.planes
            .iter()
            .zip(&other.planes)
            .flat_map(|(a, b)| (0..a.height).map(move |y| row_error(row(a, y), row(b, y))))
            .sum()
    }

    /// The visible part of the planes, one after the other.
    #[cfg(test)]
    pub fn cropped(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for plane in &self.planes {
            for y in 0..plane.height {
                S::append_bytes(
                    &plane.samples[y * plane.stride..y * plane.stride + plane.width],
                    &mut out,
                );
            }
        }
        out
    }
}

/// How far the samples of a reference picture go on around it: more than the largest block, the reach of vectors out of the picture and the
/// taps of the filter together.
const BORDER: usize = 96;

/// A plane whose samples at the edges are repeated around it.
pub struct ReferencePlane<S> {
    samples: Vec<S>,
    pub stride: usize,
    border: usize,
}

impl<S: Pixel> ReferencePlane<S> {
    fn new(plane: &Plane<S>, shift: usize) -> Self {
        let border = BORDER >> shift;
        let stride = plane.stride + 2 * border;
        let rows = plane.samples.len() / plane.stride + 2 * border;
        let mut samples = Vec::with_capacity(stride * rows);
        for y in 0..rows {
            let line = y.saturating_sub(border).min(plane.height - 1) * plane.stride;
            let line = &plane.samples[line..][..plane.width];
            let start = samples.len();
            samples.resize(start + border, line[0]);
            samples.extend_from_slice(line);
            samples.resize(start + stride, line[plane.width - 1]);
        }
        Self {
            samples,
            stride,
            border,
        }
    }

    /// The samples from a position on, which may lie outside by less than the border.
    pub fn from(&self, x: i32, y: i32) -> &[S] {
        let place = |position: i32| (position + self.border as i32) as usize;
        &self.samples[place(y) * self.stride + place(x)..]
    }
}

/// A finished picture that others are predicted from.
pub struct Reference<S> {
    pub planes: [ReferencePlane<S>; 3],
}

impl<S: Pixel> Reference<S> {
    pub fn new(picture: &Picture<S>) -> Self {
        Self {
            planes: std::array::from_fn(|plane| ReferencePlane::new(&picture.planes[plane], usize::from(plane > 0))),
        }
    }
}
