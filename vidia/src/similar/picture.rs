//! Pictures reduced to a small grey square, and the search for black bars around them.

use crate::media::{Frame, Orientation, Plane};

/// Side of the square every frame is reduced to before black bars are cut off.
const SIDE: usize = 128;
/// Side of the picture that is hashed.
pub(super) const HASHED_SIDE: usize = 16;

const BLACK_LEVEL: u8 = 32;
/// Share of dark samples that makes a whole picture black, in percent.
const BLACK_PERCENT: usize = 80;
/// Share of dark samples that makes a line part of a bar, in percent.
const BAR_PERCENT: usize = 95;
/// Largest bar, as a share of the side: more than this is a dark scene.
const MAX_BAR: usize = SIDE * 2 / 5;

/// Samples of a [`HASHED_SIDE`] square, row after row.
pub(super) type HashedPicture = [f32; HASHED_SIDE * HASHED_SIDE];

pub(super) const EMPTY_PICTURE: HashedPicture = [0.0; HASHED_SIDE * HASHED_SIDE];

pub(super) struct SmallPicture {
    /// `SIDE` rows of `SIDE` samples, black is 0 and white 255.
    samples: Vec<u8>,
}

/// Lines to cut off at each edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Bars {
    left: usize,
    right: usize,
    top: usize,
    bottom: usize,
}

impl Bars {
    pub(super) const NONE: Self = Self {
        left: 0,
        right: 0,
        top: 0,
        bottom: 0,
    };

    /// Bars present in all pictures. Black pictures say nothing and are left out.
    pub(super) fn common<'a>(pictures: impl Iterator<Item = &'a SmallPicture>) -> Self {
        let bars = pictures.filter(|picture| !picture.is_black()).map(SmallPicture::bars);
        bars.reduce(|a, b| Self {
            left: a.left.min(b.left),
            right: a.right.min(b.right),
            top: a.top.min(b.top),
            bottom: a.bottom.min(b.bottom),
        })
        .unwrap_or(Self::NONE)
    }
}

const fn cell(index: usize, size: usize, cells: usize) -> core::ops::Range<usize> {
    index * size / cells..((index + 1) * size).div_ceil(cells)
}

fn average_cells<T: Copy + Into<u32>>(samples: &[T], width: usize, height: usize) -> Vec<f32> {
    let mut averages = Vec::with_capacity(SIDE * SIDE);
    let mut sums = vec![0_u32; width];
    for row in 0..SIDE {
        let rows = cell(row, height, SIDE);
        sums.fill(0);
        let count = rows.len();
        let lines = samples.chunks_exact(width.max(1));
        for line in lines.skip(rows.start).take(count) {
            for (sum, &sample) in sums.iter_mut().zip(line) {
                *sum += sample.into();
            }
        }
        for column in 0..SIDE {
            let sums = sums.get(cell(column, width, SIDE)).unwrap_or_default();
            let total: u64 = sums.iter().map(|&sum| u64::from(sum)).sum();
            averages.push(total as f32 / (sums.len() * count).max(1) as f32);
        }
    }
    averages
}

impl SmallPicture {
    /// Reduces the luma plane to a square, turned the way a player shows it.
    pub(super) fn new(frame: &Frame, orientation: Orientation) -> Self {
        let (width, height) = (frame.width as usize, frame.height as usize);
        let averages = match &frame.planes[0] {
            Plane::U8(samples) => average_cells(samples, width, height),
            Plane::U16(samples) => average_cells(samples, width, height),
        };
        let unit = (1_u32 << (frame.bit_depth.clamp(8, 16) - 8)) as f32;
        let (black, white) = if frame.color.full_range {
            (0.0, 255.0)
        } else {
            (16.0, 235.0)
        };
        let turned = (0..SIDE * SIDE).map(|index| {
            let (row, column) = (index / SIDE, index % SIDE);
            let (x, y) = orientation.source_of((column, row), (SIDE, SIDE));
            averages.get(y * SIDE + x).copied().unwrap_or_default()
        });
        let samples = turned.map(|sample| ((sample / unit - black) * 255.0 / (white - black)).round() as u8);
        Self {
            samples: samples.collect(),
        }
    }

    pub(super) fn is_black(&self) -> bool {
        let dark = self.samples.iter().filter(|&&sample| sample <= BLACK_LEVEL).count();
        dark * 100 >= self.samples.len() * BLACK_PERCENT
    }

    fn bars(&self) -> Bars {
        let is_dark = |line: &mut dyn Iterator<Item = u8>| {
            line.filter(|&sample| sample <= BLACK_LEVEL).count() * 100 >= SIDE * BAR_PERCENT
        };
        let row = |row: usize| is_dark(&mut self.samples.iter().skip(row * SIDE).take(SIDE).copied());
        let column = |column: usize| is_dark(&mut self.samples.iter().skip(column).step_by(SIDE).copied());
        let run = |mut is_bar: Box<dyn FnMut(usize) -> bool + '_>| {
            let length = (0..MAX_BAR).take_while(|&line| is_bar(line)).count();
            if length == MAX_BAR { 0 } else { length }
        };
        Bars {
            left: run(Box::new(column)),
            right: run(Box::new(|line| column(SIDE - 1 - line))),
            top: run(Box::new(row)),
            bottom: run(Box::new(|line| row(SIDE - 1 - line))),
        }
    }

    /// The part inside the bars, scaled down.
    pub(super) fn hashed(&self, bars: Bars) -> HashedPicture {
        let columns = weights(bars.left, SIDE - bars.right);
        let rows = weights(bars.top, SIDE - bars.bottom);
        let mut narrow = [[0.0_f32; HASHED_SIDE]; SIDE];
        for (line, narrow) in self.samples.as_chunks::<SIDE>().0.iter().zip(&mut narrow) {
            for (out, (first, weights)) in narrow.iter_mut().zip(&columns) {
                *out = line
                    .iter()
                    .skip(*first)
                    .zip(weights)
                    .map(|(&s, w)| f32::from(s) * w)
                    .sum();
            }
        }
        let mut picture = [0.0; HASHED_SIDE * HASHED_SIDE];
        for (out_row, (first, weights)) in picture.as_chunks_mut::<HASHED_SIDE>().0.iter_mut().zip(&rows) {
            for (line, weight) in narrow.iter().skip(*first).zip(weights) {
                for (out, sample) in out_row.iter_mut().zip(line) {
                    *out += sample * weight;
                }
            }
        }
        picture
    }
}

/// For each output sample the first input line and the share of each line from there on.
fn weights(start: usize, end: usize) -> Vec<(usize, Vec<f32>)> {
    let step = (end - start) as f32 / HASHED_SIDE as f32;
    let share_of = |index: usize| {
        let from = (index as f32).mul_add(step, start as f32);
        let to = from + step;
        let first = from.floor() as usize;
        let last = (to.ceil() as usize).min(end);
        let weights = (first..last).map(|line| {
            let line = line as f32;
            ((line + 1.0).min(to) - line.max(from)).max(0.0) / step
        });
        (first, weights.collect())
    };
    (0..HASHED_SIDE).map(share_of).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{Chroma, ColorInfo, Rotation};

    fn frame(width: u32, height: u32, luma: impl Fn(u32, u32) -> u8) -> Frame {
        let samples = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        Frame {
            width,
            height,
            chroma: Chroma::Monochrome,
            bit_depth: 8,
            color: ColorInfo {
                full_range: true,
                ..ColorInfo::default()
            },
            pixel_aspect: None,
            pts: None,
            damaged: false,
            lost_blocks: None,
            planes: [
                Plane::U8(samples.map(|(x, y)| luma(x, y)).collect()),
                Plane::U8(Vec::new()),
                Plane::U8(Vec::new()),
            ],
            alpha: None,
        }
    }

    #[test]
    fn bars_are_cut_off() {
        let plain = SmallPicture::new(
            &frame(256, 256, |x, y| (x / 4 + y / 2 + 60) as u8),
            Orientation::UPRIGHT,
        );
        let boxed = frame(256, 384, |x, y| match y {
            64..320 => (x / 4 + (y - 64) / 2 + 60) as u8,
            _ => 0,
        });
        let boxed = SmallPicture::new(&boxed, Orientation::UPRIGHT);
        assert_eq!(Bars::common([&plain].into_iter()), Bars::NONE);
        let bars = Bars::common([&boxed].into_iter());
        assert_eq!((bars.top, bars.bottom, bars.left, bars.right), (21, 21, 0, 0));
        let (plain, boxed) = (plain.hashed(Bars::NONE), boxed.hashed(bars));
        let difference: f32 = plain.iter().zip(&boxed).map(|(a, b)| (a - b).abs()).sum();
        assert!(difference / (plain.len() as f32) < 2.0, "{difference}");
    }

    #[test]
    fn rotation_is_applied() {
        let upright = SmallPicture::new(&frame(200, 100, |x, y| (x + y / 2) as u8), Orientation::UPRIGHT);
        // the same scene stored turned by 90 degrees to the left
        let turned = SmallPicture::new(
            &frame(100, 200, |x, y| ((199 - y) + x / 2) as u8),
            Orientation::turned(Rotation::Clockwise90),
        );
        for (&a, &b) in upright.samples.iter().zip(&turned.samples) {
            assert!(a.abs_diff(b) <= 1);
        }
    }

    #[test]
    fn black_pictures_do_not_count() {
        let black = SmallPicture::new(&frame(64, 64, |_, _| 3), Orientation::UPRIGHT);
        assert!(black.is_black());
        assert_eq!(Bars::common([&black].into_iter()), Bars::NONE);
    }
}
