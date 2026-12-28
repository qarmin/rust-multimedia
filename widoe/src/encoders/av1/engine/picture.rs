//! Planes of samples, and references whose edges go on around them.

use super::{between::Between, pixel::Pixel};
use crate::encoders::common::{Frame, kernels::Block, steady::View};

#[derive(Clone)]
pub struct Plane<S = u8> {
    pub w: usize,
    pub h: usize,
    pub data: Vec<S>,
}

impl<S: Pixel> Plane<S> {
    pub fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            data: vec![S::default(); w * h],
        }
    }

    pub fn view(&self) -> View<'_, S> {
        View {
            samples: &self.data,
            stride: self.w,
            width: self.w,
            height: self.h,
        }
    }

    /// The samples from a position on, with the distance of rows.
    pub fn samples(&self, x: usize, y: usize) -> Block<'_, S> {
        (&self.data[y * self.w + x..], self.w)
    }

    pub fn samples_mut(&mut self, x: usize, y: usize) -> (&mut [S], usize) {
        (&mut self.data[y * self.w + x..], self.w)
    }
}

pub type Planes<S> = [Plane<S>; 3];

/// The frame with its last column and row repeated up to whole blocks of 8x8 samples.
pub fn padded<S: Pixel>(frame: &Frame<S>) -> Planes<S> {
    let (width, height) = (frame.width as usize, frame.height as usize);
    std::array::from_fn(|index| {
        let shift = usize::from(index > 0);
        let (width, height) = ((width + shift) >> shift, (height + shift) >> shift);
        let side = 8 >> shift;
        let mut plane = Plane::new(width.next_multiple_of(side), height.next_multiple_of(side));
        for (y, to) in plane.data.chunks_exact_mut(plane.w).enumerate() {
            let from = &frame.planes[index][y.min(height - 1) * width..][..width];
            to[..width].copy_from_slice(from);
            to[width..].fill(from[width - 1]);
        }
        plane
    })
}

pub fn squared_error<S: Pixel>(a: &Planes<S>, b: &Planes<S>) -> f64 {
    /// Samples whose squares surely fit into 32 bits together, also of 10 bits.
    const PART: usize = 1024;
    let of_part = |(a, b): (&[S], &[S])| -> u32 {
        let pairs = a.iter().zip(b);
        pairs.map(|(&a, &b)| (a.get() - b.get()).pow(2) as u32).sum()
    };
    let parts = a
        .iter()
        .zip(b)
        .flat_map(|(a, b)| a.data.chunks(PART).zip(b.data.chunks(PART)));
    parts.map(|part| u64::from(of_part(part))).sum::<u64>() as f64
}

/// The part of the planes that is shown, one after the other.
#[cfg(test)]
pub fn cropped<S: Pixel>(planes: &Planes<S>, width: usize, height: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for (index, plane) in planes.iter().enumerate() {
        let shift = usize::from(index > 0);
        for row in plane.data.chunks_exact(plane.w).take((height + shift) >> shift) {
            S::append_bytes(&row[..(width + shift) >> shift], &mut out);
        }
    }
    out
}

/// More than the largest block, the reach of vectors out of the picture and the taps of the filter together.
pub const BORDER: usize = 96;

pub struct ReferencePlane<S> {
    samples: Vec<S>,
    pub stride: usize,
    /// The true size, without the samples that fill the last blocks.
    pub width: usize,
    pub height: usize,
}

impl<S: Pixel> ReferencePlane<S> {
    fn new(plane: &Plane<S>, width: usize, height: usize) -> Self {
        let stride = plane.w + 2 * BORDER;
        let rows = plane.h + 2 * BORDER;
        let mut samples = Vec::with_capacity(stride * rows);
        for y in 0..rows {
            let line = &plane.data[y.saturating_sub(BORDER).min(height - 1) * plane.w..][..width];
            let start = samples.len();
            samples.resize(start + BORDER, line[0]);
            samples.extend_from_slice(line);
            samples.resize(start + stride, line[width - 1]);
        }
        Self {
            samples,
            stride,
            width,
            height,
        }
    }

    /// Rows with the borders.
    pub fn rows(&self) -> usize {
        self.samples.len() / self.stride
    }

    /// The place of a position, which may lie outside by less than the border.
    pub fn place(&self, x: i32, y: i32) -> usize {
        let place = |position: i32| (position + BORDER as i32) as usize;
        place(y) * self.stride + place(x)
    }

    /// The samples from a position on, which may lie outside by less than the border.
    pub fn from(&self, x: i32, y: i32) -> &[S] {
        &self.samples[self.place(x, y)..]
    }
}

/// A finished picture that others are predicted from.
pub struct Reference<S> {
    pub planes: [ReferencePlane<S>; 3],
    /// Luma between its samples, where the search may be content with nearly the right ones.
    pub between: Option<Between<S>>,
}

impl<S: Pixel> Reference<S> {
    pub fn new(planes: &Planes<S>, width: usize, height: usize, has_between: bool) -> Self {
        let planes: [ReferencePlane<S>; 3] = std::array::from_fn(|index| {
            let shift = usize::from(index > 0);
            ReferencePlane::new(&planes[index], (width + shift) >> shift, (height + shift) >> shift)
        });
        Self {
            between: has_between.then(|| Between::new(&planes[0])),
            planes,
        }
    }
}
