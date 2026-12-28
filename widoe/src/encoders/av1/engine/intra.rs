//! Prediction from the samples around a block (section 7.11.2 of the specification).

#![allow(
    clippy::inline_always,
    clippy::allow_attributes,
    reason = "only code that is inlined into a function with target features is compiled for them"
)]

use super::{motion::SIDE, picture::Plane, pixel::Pixel, shape::Shape, tables::SM_WEIGHTS};

pub const DC: u8 = 0;
pub const VERTICAL: u8 = 1;
pub const HORIZONTAL: u8 = 2;
const LAST_DIRECTION: u8 = 8;
pub const SMOOTH: u8 = 9;
pub const SMOOTH_VERTICAL: u8 = 10;
pub const SMOOTH_HORIZONTAL: u8 = 11;
pub const PAETH: u8 = 12;
pub const FROM_LUMA: u8 = 13;
pub const MODES: u8 = 13;
pub const MAX_TURN: i8 = 3;

pub const fn is_directional(mode: u8) -> bool {
    mode >= VERTICAL && mode <= LAST_DIRECTION
}

/// The corner stands before the others.
type Edge<S> = [S; 2 * SIDE + 1];

/// The samples above and to the left of a block, continued to the right and downwards.
pub struct Edges<S> {
    above: Edge<S>,
    left: Edge<S>,
    has_above: bool,
    has_left: bool,
}

/// Whether the samples right of those above and below those to the left are known.
#[derive(Clone, Copy)]
pub struct Beyond {
    pub right: bool,
    pub below: bool,
}

impl<S: Pixel> Edges<S> {
    pub fn new(plane: &Plane<S>, (x, y): (usize, usize), shape: Shape, beyond: Beyond) -> Self {
        let (width, height) = (shape.width(), shape.height());
        let (has_above, has_left) = (y > 0, x > 0);
        let at = |x: usize, y: usize| plane.data[y * plane.w + x];
        let mut above = [S::clipped(S::MIDDLE - 1); 2 * SIDE + 1];
        let mut left = [S::clipped(S::MIDDLE + 1); 2 * SIDE + 1];
        let corner = match (has_above, has_left) {
            (true, true) => at(x - 1, y - 1),
            (true, false) => at(x, y - 1),
            (false, true) => at(x - 1, y),
            (false, false) => S::clipped(S::MIDDLE),
        };
        if has_above {
            let wanted = if beyond.right { 2 * width } else { width };
            let known = wanted.min(plane.w - x);
            let (from, rest) = above[1..].split_at_mut(known);
            from.copy_from_slice(&plane.data[(y - 1) * plane.w + x..][..known]);
            rest.fill(from[known - 1]);
        } else if has_left {
            above.fill(at(x - 1, y));
        }
        if has_left {
            let wanted = if beyond.below { 2 * height } else { height };
            let known = wanted.min(plane.h - y);
            let column = plane.data[y * plane.w + x - 1..].iter().step_by(plane.w);
            for (to, &from) in left[1..=known].iter_mut().zip(column) {
                *to = from;
            }
            let last = left[known];
            left[known + 1..].fill(last);
        } else if has_above {
            left.fill(at(x, y - 1));
        }
        above[0] = corner;
        left[0] = corner;
        Self {
            above,
            left,
            has_above,
            has_left,
        }
    }

    pub fn mean(&self, shape: Shape) -> S {
        let (width, height) = (shape.width(), shape.height());
        let sum = |edge: &Edge<S>, side: usize| edge[1..=side].iter().map(|&sample| sample.get() as u32).sum::<u32>();
        let round = |sum: u32, count: usize| ((sum + count as u32 / 2) / count as u32) as i32;
        let mean = match (self.has_above, self.has_left) {
            (true, true) => round(sum(&self.above, width) + sum(&self.left, height), width + height),
            (true, false) => round(sum(&self.above, width), width),
            (false, true) => round(sum(&self.left, height), height),
            (false, false) => S::MIDDLE,
        };
        S::cut(mean)
    }

    /// Predicts a block into rows that lie `stride` apart.
    pub fn predict(&self, shape: Shape, mode: u8, turn: i8, out: (&mut [S], usize)) {
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") {
            // SAFETY: the processor has it
            unsafe { self.predict_avx2(shape, mode, turn, out) };
            return;
        }
        self.predict_any(shape, mode, turn, out);
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn predict_avx2(&self, shape: Shape, mode: u8, turn: i8, out: (&mut [S], usize)) {
        self.predict_any(shape, mode, turn, out);
    }

    #[inline(always)]
    fn predict_any(&self, shape: Shape, mode: u8, turn: i8, (out, stride): (&mut [S], usize)) {
        let (width, height) = (shape.width(), shape.height());
        let above = &self.above[1..=width];
        let rows = out
            .chunks_mut(stride)
            .take(height)
            .map(|row| &mut row[..width])
            .zip(&self.left[1..]);
        match (mode, self.has_above, self.has_left) {
            (DC, ..) | (PAETH, false, false) => {
                let mean = self.mean(shape);
                rows.for_each(|(row, _)| row.fill(mean));
            }
            (PAETH, true, false) => rows.for_each(|(row, _)| row.copy_from_slice(above)),
            (PAETH, false, true) => rows.for_each(|(row, &left)| row.fill(left)),
            (PAETH, ..) => {
                let corner = self.above[0].get() as i16;
                for (row, &left) in rows {
                    let left = left.get() as i16;
                    for (to, &above) in row.iter_mut().zip(above) {
                        let above = above.get() as i16;
                        // distances from left + above - corner
                        let (by_left, by_above) = ((above - corner).abs(), (left - corner).abs());
                        let by_corner = (left + above - 2 * corner).abs();
                        let nearest = if by_above <= by_corner { above } else { corner };
                        let nearest = if by_left <= by_above && by_left <= by_corner {
                            left
                        } else {
                            nearest
                        };
                        *to = S::cut(nearest.into());
                    }
                }
            }
            (SMOOTH..=SMOOTH_HORIZONTAL, ..) => self.smooth(shape, mode, (out, stride)),
            _ => self.directional(shape, mode, turn, (out, stride)),
        }
    }

    #[inline(always)]
    fn smooth(&self, shape: Shape, mode: u8, (out, stride): (&mut [S], usize)) {
        let (width, height) = (shape.width(), shape.height());
        let (right, bottom) = (self.above[width].get(), self.left[height].get());
        let across = &SM_WEIGHTS[width..2 * width];
        let down = &SM_WEIGHTS[height..2 * height];
        for ((row, &left), &weight) in out.chunks_mut(stride).zip(&self.left[1..]).zip(down) {
            let (left, weight) = (left.get(), i32::from(weight));
            let rows = row.iter_mut().zip(&self.above[1..]).zip(across);
            let vertical = |above: S| weight * above.get() + (256 - weight) * bottom;
            let horizontal = |column: u8| i32::from(column) * left + (256 - i32::from(column)) * right;
            match mode {
                SMOOTH => {
                    rows.for_each(|((to, &a), &c)| *to = S::cut((vertical(a) + horizontal(c) + 256) >> 9));
                }
                SMOOTH_VERTICAL => rows.for_each(|((to, &a), _)| *to = S::cut((vertical(a) + 128) >> 8)),
                _ => rows.for_each(|((to, _), &c)| *to = S::cut((horizontal(c) + 128) >> 8)),
            }
        }
    }

    #[inline(always)]
    fn directional(&self, shape: Shape, mode: u8, turn: i8, (out, stride): (&mut [S], usize)) {
        let (width, height) = (shape.width(), shape.height());
        let angle = angle(mode, turn);
        let rows = out.chunks_mut(stride).take(height);
        if angle == 90 || angle < 90 && !self.has_above {
            rows.for_each(|row| row[..width].copy_from_slice(&self.above[1..=width]));
        } else if angle == 180 || angle > 180 && !self.has_left {
            for (row, &left) in rows.zip(&self.left[1..]) {
                row[..width].fill(left);
            }
        } else if angle < 90 {
            let step = slope(angle);
            let last = width + width.min(height);
            for (y, row) in rows.enumerate() {
                along(&self.above, last, (y + 1) * step, &mut row[..width]);
            }
        } else if angle > 180 {
            let step = slope(270 - angle);
            let last = height + width.min(height);
            let mut column = [S::default(); SIDE];
            for x in 0..width {
                along(&self.left, last, (x + 1) * step, &mut column[..height]);
                for (row, &sample) in out.chunks_mut(stride).zip(&column[..height]) {
                    row[x] = sample;
                }
            }
        } else {
            self.between(angle, (width, height), (out, stride));
        }
    }

    /// Directions between the left and above, which start from both edges.
    #[inline(always)]
    fn between(&self, angle: i32, (width, height): (usize, usize), (out, stride): (&mut [S], usize)) {
        let across = slope(180 - angle) as i32;
        let down = slope(angle - 90) as i32;
        let sample = |edge: &Edge<S>, position: i32| {
            // the corner is one before the first sample
            let place = ((position >> 6) + 1) as usize;
            let share = position & 0x3e;
            S::cut((edge[place].get() * (64 - share) + edge[place + 1].get() * share + 32) >> 6)
        };
        for (y, row) in (0..height as i32).zip(out.chunks_mut(stride)) {
            for (x, to) in (0..width as i32).zip(row) {
                let above = (x << 6) - (y + 1) * across;
                *to = if above >= -64 {
                    sample(&self.above, above)
                } else {
                    sample(&self.left, (y << 6) - (x + 1) * down)
                };
            }
        }
    }
}

/// Samples along an edge from a position in 64ths on, at most the one at `last`.
#[inline(always)]
fn along<S: Pixel>(edge: &Edge<S>, last: usize, position: usize, out: &mut [S]) {
    let share = (position & 0x3e) as i32;
    let first = (position >> 6) + 1;
    for (index, to) in out.iter_mut().enumerate() {
        let place = first + index;
        *to = if place < last {
            S::cut((edge[place].get() * (64 - share) + edge[place + 1].get() * share + 32) >> 6)
        } else {
            edge[last]
        };
    }
}

const ANGLES: [i32; 8] = [90, 180, 45, 135, 113, 157, 203, 67];
const TURN: i32 = 3;

fn angle(mode: u8, turn: i8) -> i32 {
    ANGLES[usize::from(mode - VERTICAL)] + TURN * i32::from(turn)
}

/// Steps along an edge in 64ths of a sample, by half the angle.
const SLOPES: [u16; 44] = [
    0, 1023, 0, 547, 372, 0, 0, 273, 215, 0, 178, 151, 0, 132, 116, 0, 102, 0, 90, 80, 0, 71, 64, 0, 57, 51, 0, 45, 0,
    40, 35, 0, 31, 27, 0, 23, 19, 0, 15, 0, 11, 0, 7, 3,
];

fn slope(angle: i32) -> usize {
    usize::from(SLOPES[(angle >> 1) as usize])
}

/// Luma averaged to the size of chroma, three bits finer and without its mean, for the prediction of chroma from it.
pub fn luma_shape<S: Pixel>(luma: &Plane<S>, (x, y): (usize, usize), chroma: Shape) -> [i16; 32 * 32] {
    let mut out = [0; 32 * 32];
    let (width, height) = (chroma.width(), chroma.height());
    let mut sum = 0;
    for (row, to) in out.chunks_exact_mut(width).take(height).enumerate() {
        let line = |offset: usize| &luma.data[(y + 2 * row + offset) * luma.w + x..][..2 * width];
        for ((to, a), b) in to
            .iter_mut()
            .zip(line(0).as_chunks::<2>().0)
            .zip(line(1).as_chunks::<2>().0)
        {
            let four: i16 = a.iter().chain(b).map(|&sample| sample.get() as i16).sum();
            *to = 2 * four;
            sum += i32::from(*to);
        }
    }
    let count = chroma.samples() as i32;
    let mean = ((sum + count / 2) / count) as i16;
    out[..chroma.samples()].iter_mut().for_each(|value| *value -= mean);
    out
}

/// Chroma as its mean and the shape of luma times `alpha` eighths.
pub fn from_luma<S: Pixel>(mean: S, shape: &[i16], alpha: i8, chroma: Shape, (out, stride): (&mut [S], usize)) {
    let width = chroma.width();
    for (row, shape) in out
        .chunks_mut(stride)
        .zip(shape.chunks_exact(width))
        .take(chroma.height())
    {
        for (to, &value) in row.iter_mut().zip(shape) {
            let scaled = i32::from(alpha) * i32::from(value);
            let rounded = ((scaled.abs() + 32) >> 6) * scaled.signum();
            *to = S::clipped(mean.get() + rounded);
        }
    }
}
