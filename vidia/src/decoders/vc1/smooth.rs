//! Smoothing of the edges between intra blocks before their values are limited to samples: section 8.5.

use super::workspace::{BLOCKS, LUMA_BLOCKS, Macroblock, Workspace};
use crate::decoders::common::blocks::picture::Plane;

/// Smooths the two values on both sides of an edge. `start` is behind it.
fn smooth(values: &mut [i16], start: usize, across: usize, is_odd: bool) {
    let places = [start - 2 * across, start - across, start, start + across];
    let [x0, x1, x2, x3] = places.map(|place| i32::from(values[place]));
    let (r0, r1) = if is_odd { (3, 4) } else { (4, 3) };
    let smoothed = [
        7 * x0 + x3 + r0,
        -x0 + 7 * x1 + x2 + x3 + r1,
        x0 + x1 + 7 * x2 - x3 + r0,
        x0 + 7 * x3 + r1,
    ];
    for (place, value) in places.into_iter().zip(smoothed) {
        values[place] = (value >> 3) as i16;
    }
}

/// A block of a plane: its macroblock and number in it.
const fn locate(plane: usize, (x, y): (usize, usize)) -> ((usize, usize), usize) {
    if plane == 0 {
        ((x / 2, y / 2), y % 2 * 2 + x % 2)
    } else {
        ((x, y), LUMA_BLOCKS + plane - 1)
    }
}

fn is_smooth(
    macroblocks: &[Macroblock],
    columns: usize,
    plane: usize,
    here: (usize, usize),
    other: (usize, usize),
) -> bool {
    [here, other].into_iter().all(|place| {
        let ((x, y), block) = locate(plane, place);
        let info = &macroblocks[y * columns + x];
        info.is_smoothed && info.is_intra(block)
    })
}

/// Smooths the whole picture and puts the values of its intra blocks into the planes. Interlaced frames only have it
/// between left and right.
pub(super) fn smooth_picture(work: &mut Workspace, planes: &mut [Plane; 3], is_interlaced_frame: bool) {
    let (columns, rows) = work.size;
    for (plane, (values, out)) in work.unlimited.iter_mut().zip(planes.iter_mut()).enumerate() {
        let per_macroblock = if plane == 0 { 2 } else { 1 };
        let (width, height) = (columns * per_macroblock, rows * per_macroblock);
        let stride = width * 8;
        for y in 0..height {
            for x in 1..width {
                if is_smooth(&work.macroblocks, columns, plane, (x, y), (x - 1, y)) {
                    (0..8).for_each(|line| smooth(values, (y * 8 + line) * stride + x * 8, 1, line % 2 != 0));
                }
            }
        }
        for y in (1..height).filter(|_| !is_interlaced_frame) {
            if y % per_macroblock == 0 && work.slice_starts[y / per_macroblock] {
                continue;
            }
            for x in 0..width {
                if is_smooth(&work.macroblocks, columns, plane, (x, y), (x, y - 1)) {
                    (0..8).for_each(|column| smooth(values, (y * stride + x) * 8 + column, stride, column % 2 != 0));
                }
            }
        }
        for (y, x) in (0..height).flat_map(|y| (0..width).map(move |x| (y, x))) {
            let ((mx, my), block) = locate(plane, (x, y));
            debug_assert!(block < BLOCKS);
            if work.macroblocks[my * columns + mx].is_intra(block) {
                let has_fields = plane == 0 && work.macroblocks[my * columns + mx].has_field_transform;
                for line in 0..8 {
                    let start = (y * 8 + line) * stride + x * 8;
                    let shown = if has_fields {
                        my * 16 + y % 2 + 2 * line
                    } else {
                        y * 8 + line
                    };
                    let shown = shown * stride + x * 8;
                    let samples = &mut out.samples[shown..shown + 8];
                    for (sample, &value) in samples.iter_mut().zip(&values[start..start + 8]) {
                        *sample = value.clamp(0, 255) as u8;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_becomes_a_ramp() {
        let mut values = [0, 0, 80, 80];
        smooth(&mut values, 2, 1, false);
        assert_eq!(values, [10, 20, 60, 70]);
        let mut flat = [40; 4];
        smooth(&mut flat, 2, 1, true);
        assert_eq!(flat, [40; 4]);
    }
}
