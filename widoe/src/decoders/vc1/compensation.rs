//! Motion compensation: sections 8.3.6.5 and 8.3.6.6 of the standard.

#![expect(
    clippy::inline_always,
    reason = "the steps are only compiled for AVX2 when they end up in one function"
)]

use super::motion::Vector;
use crate::decoders::common::{blocks::picture::Plane, with_avx2};

/// Lines of a reference picture.
#[derive(Clone, Copy)]
pub(super) struct View<'p> {
    pub(super) planes: &'p [Plane; 3],
    /// Of the luma that is repeated outside, in samples and lines of the frame.
    pub(super) size: (usize, usize),
    /// The first line and the distance to the next one: every second line of a frame is a field.
    pub(super) first: usize,
    pub(super) step: usize,
    /// Lines outside repeat the last one of the same parity.
    pub(super) keeps_parity: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Filter {
    Bicubic,
    Bilinear,
}

const MAX_SIDE: usize = 16;
/// Largest block with the samples that interpolation needs.
const PATCH: usize = MAX_SIDE + 3;

type Patch = [u8; PATCH * PATCH];

/// Lines of samples, `stride` apart.
#[derive(Clone, Copy)]
struct Lines<'a> {
    samples: &'a [u8],
    stride: usize,
}

impl<'a> Lines<'a> {
    #[inline(always)]
    fn get<const COUNT: usize>(self, line: usize) -> &'a [u8; COUNT] {
        self.samples[line * self.stride..]
            .first_chunk()
            .expect("a patch is as wide as interpolation needs it")
    }
}

impl View<'_> {
    /// Samples from (`x`, `y`) on, copied to `patch` if some of them lie outside.
    fn lines<'a>(&'a self, plane: usize, (x, y): (i32, i32), size: (usize, usize), patch: &'a mut Patch) -> Lines<'a> {
        let shift = usize::from(plane > 0);
        let samples = &self.planes[plane];
        let last = if self.keeps_parity && self.step > 1 {
            (self.size.1 >> shift) + self.first - self.step
        } else {
            (self.size.1 >> shift) - 1
        };
        if let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y))
            && x + size.0 <= self.size.0 >> shift
            && (y + size.1 - 1) * self.step + self.first <= last
            && (self.step > 1 || self.first == 0)
        {
            return Lines {
                samples: &samples.samples[(y * self.step + self.first) * samples.width + x..],
                stride: self.step * samples.width,
            };
        }
        self.fetch(plane, (x, y), size, patch);
        Lines {
            samples: patch,
            stride: PATCH,
        }
    }

    fn fetch(&self, plane: usize, (x, y): (i32, i32), (width, height): (usize, usize), patch: &mut Patch) {
        let shift = usize::from(plane > 0);
        let samples = &self.planes[plane];
        let last_column = (self.size.0 >> shift) as i32 - 1;
        let lines = self.size.1 >> shift;
        let inside = usize::try_from(x)
            .ok()
            .filter(|x| x + width <= last_column as usize + 1);
        for (row, out) in (y..).zip(patch.as_chunks_mut::<PATCH>().0.iter_mut().take(height)) {
            let line = if self.step == 1 && self.keeps_parity {
                let last = lines as i32 - 2;
                if row < 0 {
                    (row & 1) as usize
                } else if row > last {
                    (last + (row & 1)) as usize
                } else {
                    row as usize
                }
            } else {
                let last = if self.keeps_parity {
                    lines - self.step + self.first
                } else {
                    lines - 1
                };
                let first = if self.keeps_parity { self.first } else { 0 };
                (row * self.step as i32 + self.first as i32).clamp(first as i32, last as i32) as usize
            };
            let line = &samples.samples[line * samples.width..(line + 1) * samples.width];
            if let Some(x) = inside {
                out[..width].copy_from_slice(&line[x..x + width]);
            } else {
                for (column, sample) in (x..).zip(&mut out[..width]) {
                    *sample = line[column.clamp(0, last_column) as usize];
                }
            }
        }
    }
}

/// Where predicted samples go.
pub(super) struct Target<'t> {
    pub(super) samples: &'t mut [u8],
    pub(super) stride: usize,
    /// The mean with the samples that are there counts.
    pub(super) averages: bool,
}

/// A predicted block.
#[derive(Clone, Copy)]
pub(super) struct Request {
    pub(super) plane: usize,
    /// In quarter samples.
    pub(super) position: Vector,
    pub(super) size: (usize, usize),
    pub(super) filter: Filter,
    pub(super) rounds_down: bool,
}

/// Weights at quarter samples and by how much their sum has to be shifted.
const CUBIC: [([i16; 4], u32); 4] = [
    ([0, 64, 0, 0], 6),
    ([-4, 53, 18, -3], 6),
    ([-1, 9, 9, -1], 4),
    ([-3, 18, 53, -4], 6),
];

pub(super) fn predict(view: &View<'_>, request: Request, target: &mut Target<'_>) {
    let (x, y) = (request.position.x >> 2, request.position.y >> 2);
    let fraction = ((request.position.x & 3) as usize, (request.position.y & 3) as usize);
    let (width, height) = request.size;
    let mut patch = [0; PATCH * PATCH];
    let block = if request.filter == Filter::Bicubic && fraction != (0, 0) {
        Block {
            lines: view.lines(request.plane, (x - 1, y - 1), (width + 3, height + 3), &mut patch),
            fraction,
            height,
            rounds_down: request.rounds_down,
            is_bicubic: true,
        }
    } else {
        Block {
            lines: view.lines(request.plane, (x, y), (width + 1, height + 1), &mut patch),
            fraction,
            height,
            rounds_down: request.rounds_down,
            is_bicubic: false,
        }
    };
    interpolate(block, width, target);
}

#[derive(Clone, Copy)]
struct Block<'a> {
    /// From the first sample on that takes part.
    lines: Lines<'a>,
    /// In quarter samples.
    fraction: (usize, usize),
    height: usize,
    rounds_down: bool,
    is_bicubic: bool,
}

fn interpolate(block: Block<'_>, width: usize, target: &mut Target<'_>) {
    with_avx2!(interpolate_any(block: Block<'_>, width: usize, target: &mut Target<'_>));
}

#[inline(always)]
fn interpolate_any(block: Block<'_>, width: usize, target: &mut Target<'_>) {
    match (width, block.is_bicubic) {
        (16, true) => bicubic::<16, 19>(block, target),
        (8, true) => bicubic::<8, 11>(block, target),
        (_, true) => bicubic::<4, 7>(block, target),
        (16, false) => bilinear::<16>(block, target),
        (8, false) => bilinear::<8>(block, target),
        (_, false) => bilinear::<4>(block, target),
    }
}

#[inline(always)]
fn put<const WIDTH: usize>(target: &mut Target<'_>, row: usize, values: &[i16; WIDTH]) {
    let samples = &mut target.samples[row * target.stride..][..WIDTH];
    if target.averages {
        for (sample, value) in samples.iter_mut().zip(values) {
            let value = (*value).clamp(0, 255) as u8;
            *sample = ((u16::from(*sample) + u16::from(value) + 1) >> 1) as u8;
        }
    } else {
        for (sample, value) in samples.iter_mut().zip(values) {
            *sample = (*value).clamp(0, 255) as u8;
        }
    }
}

#[inline(always)]
fn bilinear<const WIDTH: usize>(block: Block<'_>, target: &mut Target<'_>) {
    let (x, y) = (block.fraction.0 as i16, block.fraction.1 as i16);
    if (x, y) == (0, 0) && !target.averages {
        for row in 0..block.height {
            target.samples[row * target.stride..][..WIDTH].copy_from_slice(block.lines.get::<WIDTH>(row));
        }
        return;
    }
    let weights = [(4 - x) * (4 - y), x * (4 - y), (4 - x) * y, x * y];
    let rounding = 8 - i16::from(block.rounds_down);
    for row in 0..block.height {
        let [upper, lower] = [block.lines.get::<WIDTH>(row), block.lines.get::<WIDTH>(row + 1)];
        let [upper_right, lower_right] = [row, row + 1].map(|row| {
            let line = Lines {
                samples: &block.lines.samples[1..],
                ..block.lines
            };
            line.get::<WIDTH>(row)
        });
        let mut values = [0; WIDTH];
        for column in 0..WIDTH {
            let sum = i16::from(upper[column]) * weights[0]
                + i16::from(upper_right[column]) * weights[1]
                + i16::from(lower[column]) * weights[2]
                + i16::from(lower_right[column]) * weights[3];
            values[column] = (sum + rounding) >> 4;
        }
        put(target, row, &values);
    }
}

/// The weighted sums of four lines, `WIDE` samples of each, which fit into 16 bits.
#[inline(always)]
fn vertical<const WIDE: usize>(
    lines: Lines<'_>,
    row: usize,
    weights: [i16; 4],
    rounding: i16,
    shift: u32,
) -> [i16; WIDE] {
    let [a, b, c, d] = [0, 1, 2, 3].map(|line| lines.get::<WIDE>(row + line));
    let mut values = [0; WIDE];
    for column in 0..WIDE {
        let sum = i16::from(a[column]) * weights[0]
            + i16::from(b[column]) * weights[1]
            + i16::from(c[column]) * weights[2]
            + i16::from(d[column]) * weights[3];
        values[column] = (sum + rounding) >> shift;
    }
    values
}

/// `WIDE` is three more than `WIDTH`.
#[inline(always)]
fn bicubic<const WIDTH: usize, const WIDE: usize>(block: Block<'_>, target: &mut Target<'_>) {
    let (x, y) = block.fraction;
    let rounds_down = i16::from(block.rounds_down);
    let ((across, shift_x), (down, shift_y)) = (CUBIC[x], CUBIC[y]);
    // Along one direction only a single pass counts, with the rounding mirrored between the two
    if x == 0 {
        let lines = Lines {
            samples: &block.lines.samples[1..],
            ..block.lines
        };
        let rounding = (1 << (shift_y - 1)) - 1 + rounds_down;
        for row in 0..block.height {
            put(target, row, &vertical::<WIDTH>(lines, row, down, rounding, shift_y));
        }
        return;
    }
    if y == 0 {
        let rounding = (1 << (shift_x - 1)) - rounds_down;
        for row in 0..block.height {
            let line = block.lines.get::<WIDE>(row + 1);
            let mut values = [0; WIDTH];
            for column in 0..WIDTH {
                let sum = i16::from(line[column]) * across[0]
                    + i16::from(line[column + 1]) * across[1]
                    + i16::from(line[column + 2]) * across[2]
                    + i16::from(line[column + 3]) * across[3];
                values[column] = (sum + rounding) >> shift_x;
            }
            put(target, row, &values);
        }
        return;
    }
    // both passes together divide by the product of the weights, of which the second one takes 7 bits
    let shift = shift_x + shift_y - 7;
    let first_rounding = (1 << (shift - 1)) - 1 + rounds_down;
    let rounding = 64 - i32::from(rounds_down);
    for row in 0..block.height {
        let line = vertical::<WIDE>(block.lines, row, down, first_rounding, shift);
        let mut values = [0; WIDTH];
        for column in 0..WIDTH {
            let sum = i32::from(line[column]) * i32::from(across[0])
                + i32::from(line[column + 1]) * i32::from(across[1])
                + i32::from(line[column + 2]) * i32::from(across[2])
                + i32::from(line[column + 3]) * i32::from(across[3]);
            values[column] = ((sum + rounding) >> 7) as i16;
        }
        put(target, row, &values);
    }
}

/// Vector for chroma from that for luma.
pub(super) fn chroma_vector(vector: Vector, is_fast: bool) -> Vector {
    vector.map(|value| {
        let half = (value + i32::from(value & 3 == 3)) >> 1;
        if is_fast {
            half - (half & 1) * half.signum()
        } else {
            half
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp() -> [Plane; 3] {
        let mut planes = [Plane::new(32, 32), Plane::new(16, 16), Plane::new(16, 16)];
        for (at, sample) in planes[0].samples.iter_mut().enumerate() {
            *sample = (at % 32 * 4) as u8;
        }
        planes
    }

    #[test]
    fn a_ramp_moves_by_quarters() {
        let planes = ramp();
        let view = View {
            planes: &planes,
            size: (32, 32),
            first: 0,
            step: 1,
            keeps_parity: false,
        };
        for filter in [Filter::Bicubic, Filter::Bilinear] {
            for x in 0..4 {
                let position = Vector::new(8 * 4 + x, 8 * 4 + 2);
                let request = Request {
                    plane: 0,
                    position,
                    size: (8, 8),
                    filter,
                    rounds_down: false,
                };
                let mut samples = [0; 64];
                predict(
                    &view,
                    request,
                    &mut Target {
                        samples: &mut samples,
                        stride: 8,
                        averages: false,
                    },
                );
                assert_eq!(i32::from(samples[9]), 9 * 4 + x, "{filter:?}");
            }
        }
    }

    #[test]
    fn outside_the_picture_edges_repeat() {
        let planes = ramp();
        let view = View {
            planes: &planes,
            size: (32, 32),
            first: 0,
            step: 1,
            keeps_parity: false,
        };
        let request = Request {
            plane: 0,
            position: Vector::new(40 * 4, -80),
            size: (16, 16),
            filter: Filter::Bicubic,
            rounds_down: false,
        };
        let mut samples = [0; 256];
        predict(
            &view,
            request,
            &mut Target {
                samples: &mut samples,
                stride: 16,
                averages: false,
            },
        );
        assert_eq!(samples, [124; 256]);
    }
}
