//! Finds the pictures that begin another scene, from pictures shrunk to the mean of every 8x8 samples.

use crate::encoders::common::kernels::Block;

const SHRINK: usize = 8;
/// Side of the blocks that are compared, and how far they may move, in shrunk samples.
const BLOCK: usize = 4;
const REACH: usize = 2;
/// A cut costs at least this share of what the picture costs alone.
const ALONE_SHARE: f32 = 0.7;
/// A cut differs this many times more from the picture before than that one from its own.
const JUMP: f32 = 3.0;
/// Mean difference of samples below which nothing is a cut.
const LEAST: f32 = 3.0;

struct Small {
    width: usize,
    height: usize,
    /// With `REACH` more on every side, where those on the edge go on.
    samples: Vec<u8>,
}

impl Small {
    fn new((from, stride): Block, (width, height): (usize, usize)) -> Self {
        let (width, height) = (width / SHRINK, height / SHRINK);
        let mut samples = Vec::with_capacity((width + 2 * REACH) * (height + 2 * REACH));
        if width == 0 || height == 0 {
            return Self { width, height, samples };
        }
        for y in 0..height + 2 * REACH {
            let y = y.clamp(REACH, height + REACH - 1) - REACH;
            let rows: [&[u8]; SHRINK] = std::array::from_fn(|row| &from[(y * SHRINK + row) * stride..]);
            let mean = |x: usize| {
                let of_row = |row: &[u8]| {
                    row[x * SHRINK..][..SHRINK]
                        .iter()
                        .map(|&sample| u32::from(sample))
                        .sum::<u32>()
                };
                (rows.map(of_row).iter().sum::<u32>() / (SHRINK * SHRINK) as u32) as u8
            };
            let places = (0..width + 2 * REACH).map(|x| x.clamp(REACH, width + REACH - 1) - REACH);
            samples.extend(places.map(mean));
        }
        Self { width, height, samples }
    }

    /// The rows from a place on, which is counted from the first sample with the border.
    fn rows(&self, (x, y): (usize, usize), rows: usize) -> impl Iterator<Item = &[u8]> {
        let stride = self.width + 2 * REACH;
        self.samples
            .chunks_exact(stride)
            .skip(y)
            .take(rows)
            .map(move |row| &row[x..])
    }

    /// Sum of absolute differences of a block to another one, or something above `limit` if that is above it.
    fn difference(&self, before: &Self, place: (usize, usize), other: (usize, usize), limit: u32) -> u32 {
        let columns = BLOCK.min(self.width + REACH - place.0);
        let rows = BLOCK.min(self.height + REACH - place.1);
        let mut sum = 0;
        for (own, other) in self.rows(place, rows).zip(before.rows(other, rows)) {
            let pairs = own[..columns].iter().zip(&other[..columns]);
            sum += pairs.map(|(&a, &b)| u32::from(a.abs_diff(b))).sum::<u32>();
            if sum > limit {
                break;
            }
        }
        sum
    }

    fn difference_to(&self, before: &Self) -> Difference {
        let (mut moved, mut alone) = (0, 0);
        for y in (REACH..REACH + self.height).step_by(BLOCK) {
            for x in (REACH..REACH + self.width).step_by(BLOCK) {
                let mut least = self.difference(before, (x, y), (x, y), u32::MAX);
                for (down, across) in (0..=2 * REACH).flat_map(|down| (0..=2 * REACH).map(move |across| (down, across)))
                {
                    let other = (x + across - REACH, y + down - REACH);
                    least = least.min(self.difference(before, (x, y), other, least));
                }
                moved += least;
                let columns = BLOCK.min(self.width + REACH - x);
                let rows = BLOCK.min(self.height + REACH - y);
                let samples = || self.rows((x, y), rows).flat_map(|row| &row[..columns]);
                let mean = samples().map(|&sample| u32::from(sample)).sum::<u32>() / (columns * rows) as u32;
                alone += samples().map(|&sample| u32::from(sample).abs_diff(mean)).sum::<u32>();
            }
        }
        let count = (self.width * self.height) as f32;
        Difference {
            moved: moved as f32 / count,
            alone: alone as f32 / count,
        }
    }
}

/// Mean differences of the shrunk samples of a picture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Difference {
    /// To the picture before, along the motion.
    pub moved: f32,
    /// To the mean of the block they are in.
    pub alone: f32,
}

/// What follows a picture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Change {
    /// Another scene.
    Cut,
    Within(Difference),
}

#[derive(Default)]
pub struct Cuts {
    before: Option<Small>,
    usual: f32,
}

impl Cuts {
    /// Whether the next picture begins another scene.
    pub fn next(&mut self, luma: Block, size: (usize, usize)) -> bool {
        self.next_change(luma, size) == Change::Cut
    }

    /// What the next picture changes; the first one is a cut.
    pub fn next_change(&mut self, luma: Block, size: (usize, usize)) -> Change {
        let small = Small::new(luma, size);
        let Some(before) = self.before.replace(small) else {
            return Change::Cut;
        };
        let small = self.before.as_ref().unwrap_or(&before);
        let difference = small.difference_to(&before);
        let Difference { moved, alone } = difference;
        let is_cut = moved > LEAST.max(ALONE_SHARE * alone).max(JUMP * self.usual);
        self.usual = if is_cut { 0.0 } else { self.usual.midpoint(moved) };
        if is_cut {
            Change::Cut
        } else {
            Change::Within(difference)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIDE: usize = 128;

    fn scene(kind: usize, shift: usize) -> Vec<u8> {
        let mut samples = vec![0; SIDE * SIDE];
        for (index, sample) in samples.iter_mut().enumerate() {
            let (x, y) = (index % SIDE + shift, index / SIDE);
            *sample = if kind == 0 {
                (x * 3 / 2 + y / 2) as u8
            } else {
                ((x / 24 + y / 40) % 2 * 180 + 30) as u8
            };
        }
        samples
    }

    #[test]
    fn pictures_too_small_to_shrink_have_no_cuts() {
        for size in [(2, 2), (7, 64), (64, 7), (9, 9)] {
            let mut cuts = Cuts::default();
            let found = [0, 255, 0].map(|value| cuts.next((&vec![value; size.0 * size.1], size.0), size));
            let is_seen = size == (9, 9);
            assert_eq!(found, [true, is_seen, is_seen], "{size:?}");
        }
    }

    #[test]
    fn a_new_scene_is_a_cut_and_motion_is_not() {
        let mut cuts = Cuts::default();
        let mut found = Vec::new();
        for index in 0..12 {
            found.push(cuts.next((&scene(usize::from(index >= 6), index), SIDE), (SIDE, SIDE)));
        }
        let expected: Vec<bool> = (0..12).map(|index| index == 0 || index == 6).collect();
        assert_eq!(found, expected);
    }
}
