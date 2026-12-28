//! Global motion compensation: a whole picture shifted, zoomed, rotated or sheared, section 7.8.

use super::{
    header::{Layer, Sprite},
    motion::Vector,
};
use crate::decoders::common::blocks::picture::{MACROBLOCK, Plane, Prediction};

/// Division to the nearest number, halves away from zero.
const fn rounded(value: i64, divisor: i64) -> i64 {
    let half = divisor / 2;
    if value < 0 {
        (value - half) / divisor
    } else {
        (value + half) / divisor
    }
}

/// Position in the reference as a linear function of the one in the picture: `(offset + x * [0] + y * [1]) >> shift`.
#[derive(Clone, Copy)]
struct Axis {
    offset: i64,
    steps: [i64; 2],
}

struct Map {
    axes: [Axis; 2],
    shift: u32,
}

impl Map {
    fn at(&self, axis: usize, x: usize, y: usize) -> i64 {
        let Axis { offset, steps } = self.axes[axis];
        let half = if self.shift == 0 { 0 } else { 1 << (self.shift - 1) };
        (offset + steps[0] * x as i64 + steps[1] * y as i64 + half) >> self.shift
    }
}

pub(super) struct Warp {
    luma: Map,
    chroma: Map,
    /// Bits of a position below one sample.
    precision: u32,
    /// Bits of a sum of the 256 shifts of a macroblock below one unit of motion vectors.
    vector_shift: u32,
}

impl Warp {
    pub(super) fn new(layer: &Layer, sprite: Sprite, warping: &[[i32; 2]; 3]) -> Self {
        let unit = 2_i64 << sprite.accuracy;
        let ratio = 16 / unit;
        let (width, height) = (i64::from(layer.width), i64::from(layer.height));
        let point = |index: usize| warping[index].map(i64::from);
        let origin = point(0).map(|part| unit / 2 * part);
        // a second or third point: its shift against the first one, on a side as long as the next power of two
        let side = |index: usize, length: i64| {
            let bits = (length as u64).next_power_of_two().trailing_zeros();
            let virtual_length = 1_i64 << bits;
            let shifts = std::array::from_fn::<_, 2, _>(|axis| {
                let at_point = origin[axis] + unit / 2 * point(index)[axis];
                let sum = (length - virtual_length) * ratio * origin[axis] + virtual_length * ratio * at_point;
                rounded(sum, length) - ratio * origin[axis]
            });
            (bits, shifts)
        };
        let ratio_bits = ratio.trailing_zeros();
        let (offset_scale, shift, steps) = match sprite.points {
            0 | 1 => (1, 0, [[unit, 0], [0, unit]]),
            2 => {
                let (bits, [along, across]) = side(1, width);
                let along = (16 << bits) + along;
                (ratio << bits, bits + ratio_bits, [[along, -across], [across, along]])
            }
            _ => {
                let (bits_x, [xx, yx]) = side(1, width);
                let (bits_y, [xy, yy]) = side(2, height);
                let whole = 16 << (bits_x + bits_y);
                let steps = [
                    [whole + (xx << bits_y), xy << bits_x],
                    [yx << bits_y, whole + (yy << bits_x)],
                ];
                (ratio << (bits_x + bits_y), bits_x + bits_y + ratio_bits, steps)
            }
        };
        let luma = Map {
            axes: std::array::from_fn(|axis| Axis {
                offset: origin[axis] * offset_scale,
                steps: steps[axis],
            }),
            shift,
        };
        let chroma = if sprite.points <= 1 {
            Map {
                axes: std::array::from_fn(|axis| Axis {
                    offset: (origin[axis] >> 1) | (origin[axis] & 1),
                    steps: steps[axis],
                }),
                shift,
            }
        } else {
            // a chroma sample lies between four luma samples
            Map {
                axes: std::array::from_fn(|axis| Axis {
                    offset: steps[axis][0] + steps[axis][1] + 2 * origin[axis] * offset_scale
                        - 16 * (offset_scale / ratio),
                    steps: steps[axis].map(|step| 4 * step),
                }),
                shift: shift + 2,
            }
        };
        Self {
            luma,
            chroma,
            precision: 1 + sprite.accuracy,
            vector_shift: sprite.accuracy + 8 - u32::from(layer.quarter_sample),
        }
    }

    /// Vector that stands for the global motion of a macroblock when others are predicted from it.
    pub(super) fn mean_vector(&self, (column, row): (usize, usize), range: u32) -> Vector {
        let limit = 16_i64 << range;
        std::array::from_fn(|axis| {
            let mut sum = 0;
            for y in row * MACROBLOCK..(row + 1) * MACROBLOCK {
                for x in column * MACROBLOCK..(column + 1) * MACROBLOCK {
                    let place = if axis == 0 { x } else { y };
                    sum += self.luma.at(axis, x, y) - ((place as i64) << self.precision);
                }
            }
            rounded(sum, 1 << self.vector_shift).clamp(-limit, limit - 1) as i32
        })
    }

    fn plane(
        &self,
        map: &Map,
        plane: &Plane,
        (left, top): (usize, usize),
        round_down: bool,
        samples: &mut [u8],
        size: usize,
    ) {
        let unit = 1_i64 << self.precision;
        let half = unit * unit / 2 - i64::from(round_down);
        let (last_column, last_row) = (plane.width as i64 - 1, plane.height as i64 - 1);
        for (y, line) in (top..).zip(samples.chunks_exact_mut(size).take(size)) {
            for (x, sample) in (left..).zip(line) {
                let (at_x, at_y) = (map.at(0, x, y), map.at(1, x, y));
                let (part_x, part_y) = (at_x & (unit - 1), at_y & (unit - 1));
                let (at_x, at_y) = (at_x >> self.precision, at_y >> self.precision);
                let get = |x: i64, y: i64| {
                    let (x, y) = (x.clamp(0, last_column) as usize, y.clamp(0, last_row) as usize);
                    i64::from(plane.samples[y * plane.width + x])
                };
                let above = (unit - part_x) * get(at_x, at_y) + part_x * get(at_x + 1, at_y);
                let below = (unit - part_x) * get(at_x, at_y + 1) + part_x * get(at_x + 1, at_y + 1);
                *sample = (((unit - part_y) * above + part_y * below + half) >> (2 * self.precision)) as u8;
            }
        }
    }

    pub(super) fn predict(
        &self,
        planes: &[Plane; 3],
        (column, row): (usize, usize),
        round_down: bool,
        prediction: &mut Prediction,
    ) {
        const HALF: usize = MACROBLOCK / 2;
        let [luma, chroma @ ..] = planes;
        let place = (column * MACROBLOCK, row * MACROBLOCK);
        self.plane(&self.luma, luma, place, round_down, &mut prediction.luma, MACROBLOCK);
        for (plane, samples) in chroma.iter().zip(&mut prediction.chroma) {
            self.plane(
                &self.chroma,
                plane,
                (column * HALF, row * HALF),
                round_down,
                samples,
                HALF,
            );
        }
    }
}
