//! The deblocking filter of ITU-T H.263, annex J, which `WMV2` can use as well.

use wide::{i16x8, u8x16};

use crate::decoders::common::blocks::picture::{MACROBLOCK, Plane};

const BLOCK: usize = 8;
/// Table J.2.
const STRENGTHS: [i16; 32] = [
    0, 1, 1, 2, 2, 3, 3, 4, 4, 4, 5, 5, 6, 6, 7, 7, 7, 8, 8, 8, 9, 9, 9, 10, 10, 10, 11, 11, 11, 12, 12, 12,
];

/// Numbers for all places along a block.
type Lanes = i16x8;

#[inline]
fn load(samples: &[u8]) -> Lanes {
    let mut lanes = [0; 2 * BLOCK];
    lanes[..BLOCK].copy_from_slice(&samples[..BLOCK]);
    Lanes::from_u8x16_low(u8x16::from(lanes))
}

/// Divides and rounds towards zero.
#[inline]
fn divided<const SHIFT: u32>(values: Lanes) -> Lanes {
    let is_negative: Lanes = values >> 15_u32;
    (values + (is_negative & Lanes::splat((1 << SHIFT) - 1))) >> SHIFT
}

/// The samples A to D across an edge, some of which come out of range.
#[inline]
fn smoothed([a, b, c, d]: [Lanes; 4], strength: i16) -> [Lanes; 4] {
    let inner = c - b;
    let step = divided::<3>(a - d + inner + inner + inner + inner);
    // small steps are smoothed away, large ones belong to the picture
    let size = step.abs();
    let size = size.min((Lanes::splat(2 * strength) - size).max(Lanes::ZERO));
    let is_negative: Lanes = step >> 15_u32;
    let near = (size ^ is_negative) - is_negative;
    let largest: Lanes = size >> 1_u32;
    let far = divided::<2>(a - d).max(Lanes::ZERO - largest).min(largest);
    [a - far, b + near, c - near, d + far]
}

/// Filters the edge above the sample at `start`.
#[inline]
fn filter_between_rows(samples: &mut [u8], start: usize, width: usize, strength: i16) {
    let samples = &mut samples[start - 2 * width..];
    let around = std::array::from_fn(|row| load(&samples[row * width..]));
    for (row, values) in smoothed(around, strength).into_iter().enumerate() {
        let values = u8x16::narrow_i16x8(values, values).to_array();
        samples[row * width..][..BLOCK].copy_from_slice(&values[..BLOCK]);
    }
}

/// Filters the edge on the left of the sample at `start`.
#[inline]
fn filter_between_columns(samples: &mut [u8], start: usize, width: usize, strength: i16) {
    let samples = &mut samples[start - BLOCK / 2..];
    let rows = std::array::from_fn(|row| load(&samples[row * width..]));
    let mut columns = Lanes::transpose(rows);
    let [_, _, around @ .., _, _] = &mut columns;
    *around = smoothed(*around, strength);
    for (row, values) in Lanes::transpose(columns).into_iter().enumerate() {
        let values = u8x16::narrow_i16x8(values, values).to_array();
        samples[row * width..][..BLOCK].copy_from_slice(&values[..BLOCK]);
    }
}

/// Filters the edges of all blocks in macroblocks that are not skipped.
pub(super) fn smooth(planes: &mut [Plane; 3], is_coded: &[bool], columns: usize, quantizer: i32) {
    let strength = STRENGTHS[quantizer as usize];
    for (plane, size) in planes.iter_mut().zip([MACROBLOCK, BLOCK, BLOCK]) {
        let is_coded = |x: usize, y: usize| is_coded[y / size * columns + x / size];
        let Plane { samples, width, height } = plane;
        let width = *width;
        // all edges between rows come before those between columns
        for y in (BLOCK..*height).step_by(BLOCK) {
            for x in (0..width).step_by(BLOCK) {
                if is_coded(x, y) || is_coded(x, y - 1) {
                    filter_between_rows(samples, y * width + x, width, strength);
                }
            }
        }
        for y in (0..*height).step_by(BLOCK) {
            for x in (BLOCK..width).step_by(BLOCK) {
                if is_coded(x, y) || is_coded(x - 1, y) {
                    filter_between_columns(samples, y * width + x, width, strength);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_steps_are_smoothed_and_large_ones_stay() {
        for (step, expected) in [(8, [101, 103, 105, 107]), (100, [100, 100, 200, 200])] {
            let line = Lanes::splat;
            let before = [line(100), line(100), line(100 + step), line(100 + step)];
            assert_eq!(smoothed(before, 4), expected.map(line), "{step}");
        }
    }
}
