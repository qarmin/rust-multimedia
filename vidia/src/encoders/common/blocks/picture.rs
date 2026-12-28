//! Pictures padded to whole macroblocks, and motion compensation with half samples.

use crate::encoders::common::{frame::Frame, kernels};

pub const MB: usize = 16;
pub const HALF_MB: usize = 8;

#[derive(Debug, Clone)]
pub struct Plane {
    pub width: usize,
    pub height: usize,
    pub samples: Vec<u8>,
}

#[inline]
const fn mean2(a: u8, b: u8) -> u8 {
    a.midpoint(b) + ((a ^ b) & 1)
}

#[inline]
const fn mean4([a, b, c, d]: [u8; 4], round: u16) -> u8 {
    ((a as u16 + b as u16 + c as u16 + d as u16 + round) >> 2) as u8
}

impl Plane {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            samples: vec![0; width * height],
        }
    }

    /// `WIDTH` samples from the column `x` of the row `y`; outside of the plane its edges go on.
    #[inline]
    fn row<const WIDTH: usize>(&self, x: i32, y: i32) -> [u8; WIDTH] {
        let start = y.clamp(0, self.height as i32 - 1) as usize * self.width;
        let line = &self.samples[start..start + self.width];
        if x >= 0
            && let Some(inside) = line.get(x as usize..x as usize + WIDTH)
        {
            let mut out = [0; WIDTH];
            out.copy_from_slice(inside);
            return out;
        }
        std::array::from_fn(|column| line[(x + column as i32).clamp(0, self.width as i32 - 1) as usize])
    }

    /// The square of `SIDE` samples at (`x`, `y`) displaced by a vector in half samples, as a decoder predicts it.
    pub fn predict<const SIDE: usize>(
        &self,
        x: usize,
        y: usize,
        vector: [i32; 2],
        round_down: bool,
    ) -> [[u8; SIDE]; SIDE] {
        let (left, top) = (x as i32 + (vector[0] >> 1), y as i32 + (vector[1] >> 1));
        let row = |line: usize| self.row::<SIDE>(left, top + line as i32);
        let next = |line: usize| self.row::<SIDE>(left + 1, top + line as i32);
        let halves = |a: [u8; SIDE], b: [u8; SIDE]| -> [u8; SIDE] {
            if round_down {
                std::array::from_fn(|column| a[column].midpoint(b[column]))
            } else {
                std::array::from_fn(|column| mean2(a[column], b[column]))
            }
        };
        let round = if round_down { 1 } else { 2 };
        match (vector[0] & 1 != 0, vector[1] & 1 != 0) {
            (false, false) => std::array::from_fn(row),
            (true, false) => std::array::from_fn(|line| halves(row(line), next(line))),
            (false, true) => std::array::from_fn(|line| halves(row(line), row(line + 1))),
            (true, true) => std::array::from_fn(|line| {
                let (a, b, c, d) = (row(line), next(line), row(line + 1), next(line + 1));
                std::array::from_fn(|column| mean4([a[column], b[column], c[column], d[column]], round))
            }),
        }
    }

    /// The sum of the differences to a square displaced by whole samples; from `limit` on it may be too small, but not below it.
    fn whole_sad<const SIDE: usize>(&self, target: &[[u8; SIDE]; SIDE], (x, y): (i32, i32), limit: i32) -> i32 {
        let is_inside = |at: i32, size: usize| at >= 0 && at as usize + SIDE <= size;
        if is_inside(x, self.width) && is_inside(y, self.height) {
            let start = y as usize * self.width + x as usize;
            let limit = limit.max(0) as u32;
            return kernels::sad(
                (target.as_flattened(), SIDE),
                (&self.samples[start..], self.width),
                (SIDE, SIDE),
                limit,
            ) as i32;
        }
        sad(target, &std::array::from_fn(|line| self.row(x, y + line as i32)), limit)
    }

    /// The sum of the differences to the prediction of the square at (`x`, `y`).
    pub fn difference<const SIDE: usize>(
        &self,
        target: &[[u8; SIDE]; SIDE],
        (x, y): (usize, usize),
        vector: [i32; 2],
        limit: i32,
    ) -> i32 {
        if vector.iter().all(|part| part & 1 == 0) {
            return self.whole_sad(
                target,
                (x as i32 + (vector[0] >> 1), y as i32 + (vector[1] >> 1)),
                limit,
            );
        }
        sad(target, &self.predict(x, y, vector, false), limit)
    }

    pub fn block<const SIDE: usize>(&self, x: usize, y: usize) -> [[u8; SIDE]; SIDE] {
        std::array::from_fn(|line| self.row(x as i32, (y + line) as i32))
    }

    pub fn put<const SIDE: usize>(&mut self, x: usize, y: usize, values: &[[u8; SIDE]; SIDE]) {
        for (line, row) in values.iter().enumerate() {
            let start = (y + line) * self.width + x;
            self.samples[start..start + SIDE].copy_from_slice(row);
        }
    }
}

/// Sum of the absolute differences; stops early once it is above `limit`.
#[inline]
pub fn sad<const SIDE: usize>(a: &[[u8; SIDE]; SIDE], b: &[[u8; SIDE]; SIDE], limit: i32) -> i32 {
    const ROWS_BETWEEN_CHECKS: usize = 4;
    let mut sum = 0;
    for (a, b) in a.chunks(ROWS_BETWEEN_CHECKS).zip(b.chunks(ROWS_BETWEEN_CHECKS)) {
        for (a, b) in a.iter().zip(b) {
            sum += a.iter().zip(b).map(|(&a, &b)| i32::from(a.abs_diff(b))).sum::<i32>();
        }
        if sum > limit {
            break;
        }
    }
    sum
}

/// The mean of two predictions, halves rounded up.
pub fn average<const SIDE: usize>(a: &[[u8; SIDE]; SIDE], b: &[[u8; SIDE]; SIDE]) -> [[u8; SIDE]; SIDE] {
    std::array::from_fn(|y| std::array::from_fn(|x| mean2(a[y][x], b[y][x])))
}

#[derive(Debug, Clone)]
pub struct Picture {
    pub planes: [Plane; 3],
    pub columns: usize,
    pub rows: usize,
}

impl Picture {
    pub fn new(columns: usize, rows: usize) -> Self {
        Self {
            planes: [
                Plane::new(columns * MB, rows * MB),
                Plane::new(columns * HALF_MB, rows * HALF_MB),
                Plane::new(columns * HALF_MB, rows * HALF_MB),
            ],
            columns,
            rows,
        }
    }

    /// The frame with its last column and row repeated up to a whole number of macroblocks.
    pub fn from_frame(frame: &Frame) -> Self {
        let columns = (frame.width as usize).div_ceil(MB);
        let rows = (frame.height as usize).div_ceil(MB);
        let mut picture = Self::new(columns, rows);
        for (index, plane) in picture.planes.iter_mut().enumerate() {
            let (width, height) = visible_size(frame.width, frame.height, index);
            for (y, line) in plane.samples.chunks_exact_mut(plane.width).enumerate() {
                let start = y.min(height - 1) * width;
                let source = &frame.planes[index][start..start + width];
                let (visible, padding) = line.split_at_mut(width);
                visible.copy_from_slice(source);
                padding.fill(source[width - 1]);
            }
        }
        picture
    }

    /// The visible part of the planes, one after the other.
    #[cfg(test)]
    pub fn cropped(&self, width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        for (index, plane) in self.planes.iter().enumerate() {
            let (width, height) = visible_size(width, height, index);
            for line in plane.samples.chunks_exact(plane.width).take(height) {
                out.extend_from_slice(&line[..width]);
            }
        }
        out
    }
}

fn visible_size(width: u32, height: u32, plane: usize) -> (usize, usize) {
    if plane == 0 {
        (width as usize, height as usize)
    } else {
        Frame::chroma_size(width, height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predictions_round_up_and_reach_over_the_edges() {
        let mut plane = Plane::new(16, 16);
        for (index, sample) in plane.samples.iter_mut().enumerate() {
            *sample = (index * 7 % 251) as u8;
        }
        let at = |x: i32, y: i32| i32::from(plane.samples[(y.clamp(0, 15) * 16 + x.clamp(0, 15)) as usize]);
        for vector in [[0, 0], [-9, 3], [30, 30], [1, 0], [0, -1], [5, -40], [-33, 7]] {
            let predicted = plane.predict::<8>(8, 0, vector, false);
            let down = plane.predict::<8>(8, 0, vector, true);
            for (row, line) in predicted.iter().enumerate() {
                for (column, &value) in line.iter().enumerate() {
                    let (x, y) = (8 + column as i32 + (vector[0] >> 1), row as i32 + (vector[1] >> 1));
                    let (dx, dy) = (vector[0] & 1, vector[1] & 1);
                    let sum = at(x, y) + at(x + dx, y) + at(x, y + dy) + at(x + dx, y + dy);
                    assert_eq!(i32::from(value), (sum + 2) >> 2, "{vector:?}");
                    assert_eq!(i32::from(down[row][column]), (sum + 1) >> 2, "{vector:?}");
                }
            }
        }
    }
}
