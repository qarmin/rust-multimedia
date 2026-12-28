//! A picture that others are predicted from, with a border so that no position has to be clamped.

use crate::{
    decoders::{common::with_avx2, hevc::steps::Source},
    encoders::hevc::engine::pixel::Pixel,
};

/// Samples around the picture, more than a block with its filter taps reaches after its position is brought near to the picture.
const BORDER: usize = 80;
/// The largest block, and the taps of the longest filter on both sides.
const MAX_BLOCK: i32 = 64;
const TAPS_BEFORE: i32 = 3;
const TAPS_BEHIND: i32 = 4;

/// The samples of the picture and those half way to the next one on the right, below, and both.
const PLANES: usize = 4;
const WHOLE: usize = 0;
const HALF_X: usize = 1;
const HALF_Y: usize = 2;
const CENTRE: usize = 3;

/// A plane, and whether the sample is one further to the right or below.
type Place = (usize, i32, i32);

/// Two samples whose average is close to the one at a quarter position, by the fraction of y, then of x.
const QUARTERS: [[[Place; 2]; 4]; 4] = [
    [
        [(WHOLE, 0, 0), (WHOLE, 0, 0)],
        [(WHOLE, 0, 0), (HALF_X, 0, 0)],
        [(HALF_X, 0, 0), (HALF_X, 0, 0)],
        [(WHOLE, 1, 0), (HALF_X, 0, 0)],
    ],
    [
        [(WHOLE, 0, 0), (HALF_Y, 0, 0)],
        [(HALF_X, 0, 0), (HALF_Y, 0, 0)],
        [(HALF_X, 0, 0), (CENTRE, 0, 0)],
        [(HALF_X, 0, 0), (HALF_Y, 1, 0)],
    ],
    [
        [(HALF_Y, 0, 0), (HALF_Y, 0, 0)],
        [(HALF_Y, 0, 0), (CENTRE, 0, 0)],
        [(CENTRE, 0, 0), (CENTRE, 0, 0)],
        [(CENTRE, 0, 0), (HALF_Y, 1, 0)],
    ],
    [
        [(WHOLE, 0, 1), (HALF_Y, 0, 0)],
        [(HALF_Y, 0, 0), (HALF_X, 0, 1)],
        [(CENTRE, 0, 0), (HALF_X, 0, 1)],
        [(HALF_Y, 1, 0), (HALF_X, 0, 1)],
    ],
];

/// Samples half way between each and the one `step` behind it, wherever the filter does not reach over an end of the plane.
fn halves<S: Pixel>(samples: &[S], step: usize) -> Vec<S> {
    let mut found = vec![S::default(); samples.len()];
    find_halves(samples, step, &mut found[TAPS_BEFORE as usize * step..]);
    found
}

fn find_halves<S: Pixel>(samples: &[S], step: usize, found: &mut [S]) {
    with_avx2!(filter_halves::<S: Pixel>(samples: &[S], step: usize, found: &mut [S]));
}

#[inline(always)]
fn filter_halves<S: Pixel>(samples: &[S], step: usize, found: &mut [S]) {
    let count = samples.len() - (TAPS_BEFORE + TAPS_BEHIND) as usize * step;
    let row = |tap: usize| &samples[tap * step..][..count];
    let (a, b, c, d) = (row(0), row(1), row(2), row(3));
    let (e, f, g, h) = (row(4), row(5), row(6), row(7));
    let found = &mut found[..count];
    for at in 0..count {
        found[at] = S::half([a[at], b[at], c[at], d[at], e[at], f[at], g[at], h[at]]);
    }
}

pub struct RefPlane<S> {
    /// Only luma has the ones between samples.
    planes: [Vec<S>; PLANES],
    pub stride: usize,
    width: i32,
    height: i32,
}

impl<S: Pixel> RefPlane<S> {
    pub fn new(samples: &[S], width: usize) -> Self {
        let height = samples.len() / width;
        let stride = width + 2 * BORDER;
        let mut data = Vec::with_capacity(stride * (height + 2 * BORDER));
        for y in 0..height + 2 * BORDER {
            let row = &samples[y.saturating_sub(BORDER).min(height - 1) * width..][..width];
            data.resize(data.len() + BORDER, row[0]);
            data.extend_from_slice(row);
            data.resize(data.len() + BORDER, row[width - 1]);
        }
        Self {
            planes: [data, Vec::new(), Vec::new(), Vec::new()],
            stride,
            width: width as i32,
            height: height as i32,
        }
    }

    /// Luma, with nearly the samples at half positions: those both to the right and below come from rounded ones.
    pub fn luma(samples: &[S], width: usize) -> Self {
        let mut plane = Self::new(samples, width);
        let [whole, right, below, centre] = &mut plane.planes;
        *right = halves(whole, 1);
        *below = halves(whole, plane.stride);
        *centre = halves(right, plane.stride);
        plane
    }

    /// A position for the filters, which may be anywhere.
    pub fn source(&self, x: i32, y: i32) -> Source<'_, S> {
        Source {
            samples: &self.planes[WHOLE],
            start: self.index(x, y),
            stride: self.stride,
        }
    }

    /// The block whose samples are nearly the prediction with a vector in quarters, or two whose mean is.
    #[inline]
    pub fn near_quarter(&self, x: i32, y: i32, mv: [i32; 2]) -> (&[S], Option<&[S]>) {
        let (x, y) = (x + (mv[0] >> 2), y + (mv[1] >> 2));
        let at = |(plane, right, below): Place| self.of(plane, x + right, y + below);
        let [one, other] = QUARTERS[(mv[1] & 3) as usize][(mv[0] & 3) as usize];
        let is_between = (mv[0] | mv[1]) & 1 != 0;
        (at(one), is_between.then(|| at(other)))
    }

    /// The samples from a position on.
    #[inline]
    pub fn at(&self, x: i32, y: i32) -> &[S] {
        self.of(WHOLE, x, y)
    }

    #[inline]
    fn of(&self, plane: usize, x: i32, y: i32) -> &[S] {
        &self.planes[plane][self.index(x, y)..]
    }

    /// Far outside of the picture all samples of a row or a column are the same, so the position may be brought nearer.
    #[inline]
    fn index(&self, x: i32, y: i32) -> usize {
        let near = |position: i32, size: i32| {
            position
                .min(size + TAPS_BEFORE)
                .max(-(MAX_BLOCK + TAPS_BEHIND + TAPS_BEFORE))
        };
        let (x, y) = (near(x, self.width), near(y, self.height));
        (y + BORDER as i32) as usize * self.stride + (x + BORDER as i32) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::hevc::steps::{BlockSize, Fraction, PREDICTION_STRIDE, Target, interpolate_luma, store_one};

    #[test]
    fn halves_are_those_of_a_decoder() {
        const SIDE: usize = 64;
        // no contrasts that the first of two filters would have to clip
        let samples: Vec<u8> = (0..SIDE * SIDE).map(|index| (index * index % 71) as u8 + 90).collect();
        let plane = RefPlane::luma(&samples, SIDE);
        let size = BlockSize { width: 32, height: 32 };
        for (half, x, y, most) in [(HALF_X, 2, 0, 0), (HALF_Y, 0, 2, 0), (CENTRE, 2, 2, 2)] {
            let mut precise = vec![0; PREDICTION_STRIDE * PREDICTION_STRIDE];
            let mut rows = vec![0; PREDICTION_STRIDE * (PREDICTION_STRIDE + 7)];
            interpolate_luma(
                plane.source(-5, 20),
                size,
                Fraction { x, y },
                8,
                &mut rows,
                &mut precise,
            );
            let mut exact = [0_u8; 32 * 32];
            let target = Target {
                samples: &mut exact[..],
                stride: 32,
                depth: 8,
            };
            store_one(target, size, &precise);
            let near = plane.of(half, -5, 20).chunks(plane.stride);
            for (exact, near) in exact.as_chunks::<32>().0.iter().zip(near) {
                assert!(
                    exact
                        .iter()
                        .zip(near)
                        .all(|(exact, &near)| exact.abs_diff(near) <= most)
                );
            }
        }
    }
}
