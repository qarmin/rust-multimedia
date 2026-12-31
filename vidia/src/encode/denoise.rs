//! Takes noise out of pictures before they are encoded. Every sample is first moved towards those around it that differ
//! by no more than noise does, so edges stay, and then towards the same place in the filtered picture before, by a
//! weight that falls with the mean difference of the blocks around both, so what moves leaves no trail.

use crate::media::{Frame, Plane};

/// Samples of all depths are brought to so many bits, which leaves room for the sum of the differences in `i16`.
const WORKING_BITS: u8 = 12;
const STEPS_PER_LEVEL: f32 = 16.0;
const NEIGHBOURS: usize = 9;
/// A ninth in 16 bit fixed point.
const NINTH: i32 = 7282;
const HALF: i32 = 1 << 15;
/// Chroma keeps more, as its details are few and wrong colours are seen sooner than noise.
const CHROMA_SHARE: f32 = 0.75;

/// What is too large for noise, in levels of 8 bits for each step of the strength.
#[derive(Debug, Clone, Copy)]
struct Limits {
    /// A neighbour that differs by this much still counts in full, by twice as much not at all.
    around: i16,
    /// The sum of the differences of nine samples at which the picture before does not count at all.
    before: f32,
    /// The farthest that the picture before moves a sample.
    farthest: f32,
}

impl Limits {
    fn new(strength: f32) -> Self {
        const AROUND: f32 = 1.5;
        const BEFORE: f32 = 2.0;
        const FARTHEST: f32 = 2.0;
        let steps = strength * STEPS_PER_LEVEL;
        Self {
            around: (steps * AROUND).round().max(1.0) as i16,
            before: steps * BEFORE * NEIGHBOURS as f32,
            farthest: steps * FARTHEST,
        }
    }
}

/// A plane with a border of one repeated sample on every side.
#[derive(Debug, Clone, Default)]
struct Padded {
    samples: Vec<i16>,
    stride: usize,
}

impl Padded {
    fn new(width: usize, height: usize) -> Self {
        Self {
            samples: vec![0; (width + 2) * (height + 2)],
            stride: width + 2,
        }
    }

    fn row_mut(&mut self, y: usize) -> &mut [i16] {
        self.samples
            .chunks_exact_mut(self.stride)
            .nth(y + 1)
            .and_then(|row| row.get_mut(1..))
            .and_then(|row| row.split_last_mut())
            .map(|(_, row)| row)
            .unwrap_or_default()
    }

    /// Repeats the outer samples once all rows are there.
    fn close(&mut self) {
        let stride = self.stride;
        for row in self.samples.chunks_exact_mut(stride) {
            if let [left, first, .., last, right] = row {
                (*left, *right) = (*first, *last);
            } else if let [left, only, right] = row {
                (*left, *right) = (*only, *only);
            }
        }
        let end = self.samples.len();
        self.samples.copy_within(stride..2 * stride, 0);
        self.samples.copy_within(end - 2 * stride..end - stride, end - stride);
    }

    /// The rows above, at and below each row of the plane, with their borders.
    fn rows(&self) -> impl Iterator<Item = [&[i16]; 3]> {
        self.samples.windows(3 * self.stride).step_by(self.stride).map(|rows| {
            let (above, rest) = rows.split_at(self.stride);
            let (row, below) = rest.split_at(self.stride);
            [above, row, below]
        })
    }
}

#[derive(Debug, Default)]
struct PlaneFilter {
    /// The filtered picture before, without borders.
    before: Vec<i16>,
    input: Padded,
    differences: Padded,
}

/// How far a neighbour pulls: all of the difference while it may be noise, then less and less.
#[inline]
fn pull(difference: i16, limit: i16) -> i16 {
    let size = difference.abs();
    let pulled = size.min(2 * limit - size).max(0);
    if difference < 0 { -pulled } else { pulled }
}

/// The nine samples around each place of a row as slices that begin at the left, the middle and the right one.
fn shifted(row: &[i16], width: usize) -> [&[i16]; 3] {
    [0, 1, 2].map(|start| row.get(start..start + width).unwrap_or_default())
}

fn filter_row(rows: [&[i16]; 3], limit: i16, out: &mut [i16]) {
    let width = out.len();
    let [above, middle, below] = rows.map(|row| shifted(row, width));
    let mut sums = [0_i16; BLOCK];
    for (start, out) in (0..).step_by(BLOCK).zip(out.chunks_mut(BLOCK)) {
        let part = |row: &'_ [i16]| -> [i16; BLOCK] {
            let mut samples = [0; BLOCK];
            let row = row.get(start..).unwrap_or_default();
            samples.iter_mut().zip(row).for_each(|(sample, &value)| *sample = value);
            samples
        };
        let centre = part(middle[1]);
        sums.fill(0);
        let around = [
            above[0], above[1], above[2], middle[0], middle[2], below[0], below[1], below[2],
        ];
        for row in around {
            let row = part(row);
            for ((sum, &sample), &centre) in sums.iter_mut().zip(&row).zip(&centre) {
                *sum += pull(sample - centre, limit);
            }
        }
        for ((out, &sum), &centre) in out.iter_mut().zip(&sums).zip(&centre) {
            *out = centre + ((i32::from(sum) * NINTH + HALF) >> 16) as i16;
        }
    }
}

/// Samples that are filtered at once.
const BLOCK: usize = 32;

impl PlaneFilter {
    fn apply(&mut self, plane: &mut Plane, (width, height): (usize, usize), depth: u8, limits: Limits) {
        if width == 0 || height == 0 {
            return;
        }
        if self.input.samples.len() != (width + 2) * (height + 2) || self.input.stride != width + 2 {
            *self = Self {
                before: Vec::new(),
                input: Padded::new(width, height),
                differences: Padded::new(width, height),
            };
        }
        let shift = WORKING_BITS.saturating_sub(depth);
        let excess = depth.saturating_sub(WORKING_BITS);
        for y in 0..height {
            let row = self.input.row_mut(y);
            let start = y * width;
            match plane {
                Plane::U8(samples) => {
                    let samples = samples.get(start..).unwrap_or_default();
                    row.iter_mut()
                        .zip(samples)
                        .for_each(|(to, &from)| *to = i16::from(from) << shift);
                }
                Plane::U16(samples) => {
                    let samples = samples.get(start..).unwrap_or_default();
                    row.iter_mut()
                        .zip(samples)
                        .for_each(|(to, &from)| *to = ((from >> excess) << shift) as i16);
                }
            }
        }
        self.input.close();
        let mut filtered = vec![0_i16; width * height];
        for (rows, out) in self.input.rows().zip(filtered.chunks_exact_mut(width)) {
            filter_row(rows, limits.around, out);
        }
        if self.before.len() == filtered.len() {
            self.blend(&mut filtered, width, limits);
        }
        let rounding = (1_i16 << shift) >> 1;
        let most = (1_i32 << (depth - excess)) - 1;
        let sample = |value: i16| i32::from((value + rounding) >> shift).clamp(0, most);
        match plane {
            Plane::U8(samples) => {
                samples
                    .iter_mut()
                    .zip(&filtered)
                    .for_each(|(to, &from)| *to = sample(from) as u8);
            }
            Plane::U16(samples) => {
                samples
                    .iter_mut()
                    .zip(&filtered)
                    .for_each(|(to, &from)| *to = (sample(from) << excess) as u16);
            }
        }
        self.before = filtered;
    }

    fn blend(&mut self, filtered: &mut [i16], width: usize, limits: Limits) {
        /// How much of the picture before stays at most.
        const MOST: f32 = 0.85;
        /// How steeply the weight falls once the blocks differ.
        const SLOPE: f32 = 2.0;
        for (y, (new, old)) in filtered
            .chunks_exact(width)
            .zip(self.before.chunks_exact(width))
            .enumerate()
        {
            let row = self.differences.row_mut(y);
            row.iter_mut()
                .zip(new)
                .zip(old)
                .for_each(|((to, &new), &old)| *to = (new - old).abs());
        }
        self.differences.close();
        let fall = SLOPE / limits.before;
        let mut columns = vec![0_u16; width + 2];
        let rows = self.differences.rows();
        let pictures = filtered.chunks_exact_mut(width).zip(self.before.chunks_exact(width));
        for (rows, (new, old)) in rows.zip(pictures) {
            let [above, middle, below] = rows;
            for ((sum, &a), (&b, &c)) in columns.iter_mut().zip(above).zip(middle.iter().zip(below)) {
                *sum = a as u16 + b as u16 + c as u16;
            }
            let [left, centre, right] = [0, 1, 2].map(|start| columns.get(start..start + width).unwrap_or_default());
            let sums = left.iter().zip(centre).zip(right);
            for ((new, &old), ((&left, &centre), &right)) in new.iter_mut().zip(old).zip(sums) {
                let difference = f32::from(left + centre + right);
                let weight = (SLOPE - difference * fall).clamp(0.0, MOST);
                let step = (weight * f32::from(old - *new)).clamp(-limits.farthest, limits.farthest);
                *new += step as i16;
            }
        }
    }
}

/// Filters the pictures of one video in their order.
#[derive(Debug)]
pub struct NoiseFilter {
    luma: Limits,
    chroma: Limits,
    planes: [PlaneFilter; 3],
}

impl NoiseFilter {
    /// For noise that is barely seen.
    pub const LOWEST: f32 = 1.0;
    /// Fine details go with the noise.
    pub const HIGHEST: f32 = 10.0;

    /// The strength is about the standard deviation of the noise in levels of 8 bits, limited to
    /// [`LOWEST`](Self::LOWEST) and [`HIGHEST`](Self::HIGHEST).
    pub fn new(strength: f32) -> Self {
        let strength = strength.clamp(Self::LOWEST, Self::HIGHEST);
        Self {
            luma: Limits::new(strength),
            chroma: Limits::new(strength * CHROMA_SHARE),
            planes: std::array::from_fn(|_| PlaneFilter::default()),
        }
    }

    pub fn apply(&mut self, frame: &mut Frame) {
        let (chroma_width, chroma_height) = frame.chroma.plane_size(frame.width, frame.height);
        let sizes = [
            (frame.width, frame.height),
            (chroma_width, chroma_height),
            (chroma_width, chroma_height),
        ];
        for (index, (filter, plane)) in self.planes.iter_mut().zip(&mut frame.planes).enumerate() {
            let limits = if index == 0 { self.luma } else { self.chroma };
            let size = sizes
                .get(index)
                .map_or((0, 0), |&(width, height)| (width as usize, height as usize));
            filter.apply(plane, size, frame.bit_depth, limits);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{Chroma, ColorInfo};

    fn frame(width: u32, height: u32, luma: Plane, bit_depth: u8) -> Frame {
        Frame {
            width,
            height,
            chroma: Chroma::Monochrome,
            bit_depth,
            color: ColorInfo::default(),
            pixel_aspect: None,
            pts: None,
            damaged: false,
            lost_blocks: None,
            planes: [luma, Plane::U8(Vec::new()), Plane::U8(Vec::new())],
            alpha: None,
        }
    }

    /// Between -`size` and `size`, another one at each call.
    fn noise(state: &mut u32, size: i32) -> i32 {
        *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*state >> 16) as i32 % (2 * size + 1) - size
    }

    /// Mean difference of the samples.
    fn difference(plane: &Plane, wanted: &[u8]) -> f64 {
        let Plane::U8(samples) = plane else {
            panic!("another depth");
        };
        let sum: u32 = samples
            .iter()
            .zip(wanted)
            .map(|(&a, &b)| u32::from(a.abs_diff(b)))
            .sum();
        f64::from(sum) / wanted.len() as f64
    }

    #[test]
    fn noise_goes_and_the_edge_stays() {
        const SIZE: u32 = 64;
        let clean: Vec<u8> = (0..SIZE * SIZE)
            .map(|at| if at % SIZE < 30 { 60 } else { 180 })
            .collect();
        let (mut state, mut filter) = (1, NoiseFilter::new(4.0));
        let mut left = Vec::new();
        for _ in 0..8 {
            let noisy = clean
                .iter()
                .map(|&sample| (i32::from(sample) + noise(&mut state, 6)) as u8)
                .collect();
            let mut picture = frame(SIZE, SIZE, Plane::U8(noisy), 8);
            let before = difference(&picture.planes[0], &clean);
            filter.apply(&mut picture);
            left.push(difference(&picture.planes[0], &clean) / before);
        }
        assert!(left[0] < 0.6, "{left:?}");
        assert!(left[7] < 0.3, "{left:?}");
    }

    #[test]
    fn what_changes_leaves_no_trail() {
        let mut filter = NoiseFilter::new(NoiseFilter::HIGHEST);
        for level in [20, 200, 90] {
            let mut picture = frame(20, 7, Plane::U8(vec![level; 20 * 7]), 8);
            filter.apply(&mut picture);
            assert_eq!(picture.planes[0], Plane::U8(vec![level; 20 * 7]));
        }
    }

    #[test]
    fn all_sizes_and_depths() {
        let mut filter = NoiseFilter::new(f32::NAN);
        for (width, height, depth) in [(1, 1, 8), (2, 1, 10), (1, 3, 12), (33, 2, 16), (0, 0, 8)] {
            let most = (1_u32 << depth) - 1;
            let samples = vec![most as u16; (width * height) as usize];
            let plane = if depth == 8 {
                Plane::U8(samples.iter().map(|&sample| sample as u8).collect())
            } else {
                Plane::U16(samples)
            };
            let mut picture = frame(width, height, plane.clone(), depth);
            filter.apply(&mut picture);
            let Plane::U16(samples) = &picture.planes[0] else {
                assert_eq!(picture.planes[0], plane);
                continue;
            };
            let excess = depth.saturating_sub(WORKING_BITS);
            assert!(
                samples
                    .iter()
                    .all(|&sample| u32::from(sample) >> excess == most >> excess)
            );
        }
    }
}
