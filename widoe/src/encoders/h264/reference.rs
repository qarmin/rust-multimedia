//! A picture that others are predicted from (8.4.2.2 of ITU-T H.264): its samples and those half way between them are kept with a border, so that
//! a prediction is a copy or the average of two copies and no position is clamped.

use std::sync::Arc;

use super::{
    motion::{Motion, Vector},
    picture::{CHROMA_MB, LUMA, MB, Picture},
    weights::Weights,
};
use crate::encoders::common::kernels::{Block, average};

/// Samples of luma around the picture. The six tap filter takes the outermost ones.
const BORDER: usize = 64;
const CHROMA_BORDER: usize = BORDER / 2;
/// The part of the border in which blocks may begin or end.
const USABLE: i32 = BORDER as i32 - 4;
const TAPS_BEFORE: usize = 2;
const TAPS_BEHIND: usize = 3;
const FRACTION_MASK: i32 = 3;
const EIGHTH: i32 = 8;

const WHOLE: usize = 0;
const HALF_X: usize = 1;
const HALF_Y: usize = 2;
const CENTRE: usize = 3;

/// The two samples whose average is the sample at a quarter position: plane, then whether one further to the right or below.
type Source = (usize, usize, usize);

/// By the fraction of y, then of x. A pair of equal sources is the source itself.
const QUARTERS: [[[Source; 2]; 4]; 4] = [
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

/// Motion of the first quadrant of a macroblock, with the distance of the pictures it was found for.
pub(super) type Movement = (Vector, i32);

/// A decoded picture with what the coding of later ones needs of it.
#[derive(Clone)]
pub(super) struct Stored {
    pub(super) samples: Reference,
    /// Weights that `samples` count with.
    pub(super) weights: Option<Weights>,
    /// Position among the pictures as they are shown.
    pub(super) number: i64,
    /// Strength of the loop filter in it, in the units of the slice header.
    pub(super) filter_offset: i32,
    /// The picture without a border.
    pub(super) picture: Arc<Picture>,
    /// Of every macroblock.
    pub(super) motion: Arc<[[Motion; 4]]>,
    pub(super) movements: Arc<[Option<Movement>]>,
}

impl Stored {
    pub(super) fn with_weights(&self, weights: Weights) -> Self {
        Self {
            samples: self.samples.with_weights(&weights),
            weights: Some(weights),
            ..self.clone()
        }
    }

    /// Quadrants of a macroblock that have hardly moved from the picture nearest to this one, `colZeroFlag` of 8.4.1.2.2.
    pub(super) fn resting(&self, at: usize) -> [bool; 4] {
        self.motion[at].map(|motion| {
            motion
                .sources()
                .next()
                .is_some_and(|(_, ref_idx, (x, y))| ref_idx == 0 && x.abs() <= 1 && y.abs() <= 1)
        })
    }
}

fn padded(picture: &Picture, plane: usize, border: usize) -> (Vec<u8>, usize) {
    let (width, height) = (picture.stride(plane), picture.rows(plane));
    let stride = width + 2 * border;
    let mut out = Vec::with_capacity(stride * (height + 2 * border));
    for y in 0..height + 2 * border {
        let row = &picture.planes[plane][y.saturating_sub(border).min(height - 1) * width..][..width];
        out.resize(out.len() + border, row[0]);
        out.extend_from_slice(row);
        out.resize(out.len() + border, row[width - 1]);
    }
    (out, stride)
}

fn filter6([a, b, c, d, e, f]: [i32; 6]) -> i32 {
    a + f - 5 * (b + e) + 20 * (c + d)
}

/// The planes of a picture with a border around them.
struct Planes {
    luma: [Vec<u8>; 4],
    stride: usize,
    chroma: [Vec<u8>; 2],
    chroma_stride: usize,
    mb_width: usize,
    mb_height: usize,
}

struct Weighted {
    /// What every sample becomes, by plane.
    tables: [[u8; 256]; 3],
    luma: [Vec<u8>; 4],
}

#[derive(Clone)]
pub(super) struct Reference {
    planes: Arc<Planes>,
    weighted: Option<Arc<Weighted>>,
}

impl Reference {
    pub(super) fn new(picture: &Picture) -> Self {
        let (whole, stride) = padded(picture, LUMA, BORDER);
        let [half_x, half_y, centre] = halves(&whole, stride);
        let [(cb, chroma_stride), (cr, _)] = [1, 2].map(|plane| padded(picture, plane, CHROMA_BORDER));
        Self {
            planes: Arc::new(Planes {
                luma: [whole, half_x, half_y, centre],
                stride,
                chroma: [cb, cr],
                chroma_stride,
                mb_width: picture.mb_width,
                mb_height: picture.mb_height,
            }),
            weighted: None,
        }
    }

    /// The same picture whose samples count weighted.
    pub(super) fn with_weights(&self, weights: &Weights) -> Self {
        let tables = weights.tables();
        let through = |plane: &Vec<u8>| plane.iter().map(|&sample| tables[LUMA][usize::from(sample)]).collect();
        Self {
            planes: Arc::clone(&self.planes),
            weighted: Some(Arc::new(Weighted {
                luma: self.planes.luma.each_ref().map(through),
                tables,
            })),
        }
    }

    /// The planes of luma that predictions are taken from.
    fn luma_planes(&self) -> &[Vec<u8>; 4] {
        self.weighted
            .as_ref()
            .map_or(&self.planes.luma, |weighted| &weighted.luma)
    }

    /// Whether a block of the macroblock, moved by the vector, stays inside of the border.
    pub(super) fn reaches(&self, mbx: usize, mby: usize, vector: Vector) -> bool {
        let inside = |position: usize, count: usize, moved: i32| {
            let start = (position * MB) as i32 + (moved >> 2);
            start >= -USABLE && start < (count * MB) as i32 + USABLE - MB as i32
        };
        inside(mbx, self.planes.mb_width, vector.0) && inside(mby, self.planes.mb_height, vector.1)
    }

    /// The samples at a whole position, which may be moved by less than the border.
    pub(super) fn whole(&self, x: usize, y: usize, (dx, dy): (i32, i32)) -> Block<'_> {
        (
            &self.luma_planes()[WHOLE][self.position(x, y, dx, dy)..],
            self.planes.stride,
        )
    }

    fn position(&self, x: usize, y: usize, dx: i32, dy: i32) -> usize {
        let row = (y + BORDER).wrapping_add_signed(dy as isize);
        row * self.planes.stride + (x + BORDER).wrapping_add_signed(dx as isize)
    }

    /// The one or two parts of `planes` whose average is the luma at (`x`, `y`) moved by a vector in quarters.
    fn sources<'a>(
        &self,
        planes: &'a [Vec<u8>; 4],
        (x, y): (usize, usize),
        vector: Vector,
    ) -> (Block<'a>, Option<Block<'a>>) {
        let at = self.position(x, y, vector.0 >> 2, vector.1 >> 2);
        let stride = self.planes.stride;
        let [first, second] = QUARTERS[(vector.1 & FRACTION_MASK) as usize][(vector.0 & FRACTION_MASK) as usize];
        let samples = |(plane, right, below): Source| (&planes[plane][at + right + below * stride..], stride);
        (samples(first), (first != second).then(|| samples(second)))
    }

    /// What the search compares with: the average of these parts, which with weights is only nearly the prediction between two samples.
    pub(super) fn luma_sources(&self, x: usize, y: usize, vector: Vector) -> (Block<'_>, Option<Block<'_>>) {
        self.sources(self.luma_planes(), (x, y), vector)
    }

    /// Luma for the block at (`x`, `y`) moved by a vector in quarters: a part of the picture or, averaged, `scratch` with rows of 16 samples.
    pub(super) fn luma<'a>(
        &'a self,
        x: usize,
        y: usize,
        vector: Vector,
        size: (usize, usize),
        scratch: &'a mut [u8; MB * MB],
    ) -> Block<'a> {
        let (first, second) = self.luma_sources(x, y, vector);
        if second.is_none() {
            return first;
        }
        // the weight comes after the average
        if let (first, Some(second)) = self.sources(&self.planes.luma, (x, y), vector) {
            average(first, second, size, scratch);
        }
        if let Some(weighted) = &self.weighted {
            for sample in scratch.iter_mut() {
                *sample = weighted.tables[LUMA][usize::from(*sample)];
            }
        }
        (scratch, MB)
    }

    /// Chroma for the block at (`x`, `y`) of its plane into rows of 8 samples; the vector counts eighths of a sample there.
    pub(super) fn chroma(
        &self,
        plane: usize,
        x: usize,
        y: usize,
        vector: Vector,
        size: (usize, usize),
        out: &mut [u8],
    ) {
        if size.0 == CHROMA_MB {
            self.chroma_rows::<CHROMA_MB>(plane, x, y, vector, size.1, out);
        } else {
            self.chroma_rows::<{ CHROMA_MB / 2 }>(plane, x, y, vector, size.1, out);
        }
    }

    fn chroma_rows<const N: usize>(
        &self,
        plane: usize,
        x: usize,
        y: usize,
        vector: Vector,
        height: usize,
        out: &mut [u8],
    ) {
        let row = (y + CHROMA_BORDER).wrapping_add_signed((vector.1 >> 3) as isize);
        let at = row * self.planes.chroma_stride + (x + CHROMA_BORDER).wrapping_add_signed((vector.0 >> 3) as isize);
        let (fx, fy) = ((vector.0 & (EIGHTH - 1)) as u16, (vector.1 & (EIGHTH - 1)) as u16);
        let (rx, ry) = (EIGHTH as u16 - fx, EIGHTH as u16 - fy);
        let weights = [rx * ry, fx * ry, rx * fy, fx * fy];
        let samples = &self.planes.chroma[plane][at..];
        let line = |y: usize, right: usize| {
            samples[y * self.planes.chroma_stride + right..]
                .first_chunk::<N>()
                .copied()
                .unwrap_or([0; N])
        };
        if fx == 0 && fy == 0 && self.weighted.is_none() {
            for (y, to) in out.chunks_mut(CHROMA_MB).take(height).enumerate() {
                to[..N].copy_from_slice(&line(y, 0));
            }
            return;
        }
        for (y, to) in out.chunks_mut(CHROMA_MB).take(height).enumerate() {
            let (a, b, c, d) = (line(y, 0), line(y, 1), line(y + 1, 0), line(y + 1, 1));
            for (x, to) in to.iter_mut().take(N).enumerate() {
                let sum = weights[0] * u16::from(a[x])
                    + weights[1] * u16::from(b[x])
                    + weights[2] * u16::from(c[x])
                    + weights[3] * u16::from(d[x]);
                *to = ((sum + 32) >> 6) as u8;
            }
            if let Some(weighted) = &self.weighted {
                for to in to.iter_mut().take(N) {
                    *to = weighted.tables[1 + plane][usize::from(*to)];
                }
            }
        }
    }
}

/// Filters `out.len()` samples from six rows, or from one row taken at six places.
#[expect(clippy::inline_always, reason = "compiled for AVX2 inside of `find_halves_avx2`")]
#[inline(always)]
fn filter_row<T: Copy + Into<i32>, U>([a, b, c, d, e, f]: [&[T]; 6], out: &mut [U], finish: impl Fn(i32) -> U) {
    let count = out.len();
    let (a, b, c) = (&a[..count], &b[..count], &c[..count]);
    let (d, e, f) = (&d[..count], &e[..count], &f[..count]);
    for (x, to) in out.iter_mut().enumerate() {
        *to = finish(filter6([
            a[x].into(),
            b[x].into(),
            c[x].into(),
            d[x].into(),
            e[x].into(),
            f[x].into(),
        ]));
    }
}

/// Samples half way to the next one on the right, below, and both.
fn halves(whole: &[u8], stride: usize) -> [Vec<u8>; 3] {
    let mut out = [(); 3].map(|()| vec![0_u8; whole.len()]);
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has AVX2
        unsafe { find_halves_avx2(whole, stride, &mut out) };
        return out;
    }
    find_halves(whole, stride, &mut out);
    out
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn find_halves_avx2(whole: &[u8], stride: usize, out: &mut [Vec<u8>; 3]) {
    find_halves(whole, stride, out);
}

#[expect(clippy::inline_always, reason = "compiled for AVX2 inside of `find_halves_avx2`")]
#[inline(always)]
fn find_halves(whole: &[u8], stride: usize, [half_x, half_y, centre]: &mut [Vec<u8>; 3]) {
    let rows = whole.len() / stride;
    let mut sums = vec![0_i16; stride];
    let last = stride - TAPS_BEHIND - TAPS_BEFORE;
    let once = |sum: i32| ((sum + 16) >> 5).clamp(0, 255) as u8;
    let twice = |sum: i32| ((sum + 512) >> 10).clamp(0, 255) as u8;
    for y in 0..rows {
        let row = &whole[y * stride..][..stride];
        let inside = y * stride + TAPS_BEFORE..y * stride + TAPS_BEFORE + last;
        filter_row(
            [row, &row[1..], &row[2..], &row[3..], &row[4..], &row[5..]],
            &mut half_x[inside.clone()],
            once,
        );
        if y < TAPS_BEFORE || y + TAPS_BEHIND >= rows {
            continue;
        }
        let near = |tap: usize| &whole[(y + tap - TAPS_BEFORE) * stride..][..stride];
        filter_row(
            [near(0), near(1), near(2), near(3), near(4), near(5)],
            &mut sums,
            |sum| sum as i16,
        );
        for (to, &sum) in half_y[y * stride..].iter_mut().zip(&sums) {
            *to = once(i32::from(sum));
        }
        filter_row(
            [&sums, &sums[1..], &sums[2..], &sums[3..], &sums[4..], &sums[5..]],
            &mut centre[inside],
            twice,
        );
    }
}
