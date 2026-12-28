//! The filter over the edges of blocks (annex J), whose results the next pictures are predicted from.

use crate::decoders::common::blocks::picture::{MACROBLOCK, Plane};

const BLOCK: usize = 8;

/// Table J.2: how much a quantizer lets the filter change.
#[rustfmt::skip]
const STRENGTHS: [i32; 32] = [
    0, 1, 1, 2, 2, 3, 3, 4, 4, 4, 5, 5, 6, 6, 7, 7,
    7, 8, 8, 8, 9, 9, 9, 10, 10, 10, 11, 11, 11, 12, 12, 12,
];

/// Filters the pictures of a frame. `quantizers` has that of every coded macroblock, `for_chroma` tells the one of
/// chroma from it.
pub(super) fn filter(
    planes: &mut [Plane; 3],
    quantizers: &[Option<u8>],
    columns: usize,
    for_chroma: impl Fn(i32) -> i32,
) {
    for (index, plane) in planes.iter_mut().enumerate() {
        let is_luma = index == 0;
        let size = if is_luma { MACROBLOCK } else { MACROBLOCK / 2 };
        let strength = |before: (usize, usize), after: (usize, usize)| {
            let of = |(x, y): (usize, usize)| quantizers.get(y / size * columns + x / size).copied().flatten();
            let quantizer = i32::from(of(after).or_else(|| of(before))?);
            let quantizer = if is_luma { quantizer } else { for_chroma(quantizer) };
            STRENGTHS.get(quantizer as usize).copied()
        };
        let (width, height) = (plane.width, plane.height);
        for y in (BLOCK..height).step_by(BLOCK) {
            for x in (0..width).step_by(BLOCK) {
                if let Some(strength) = strength((x, y - 1), (x, y)) {
                    filter_edge(&mut plane.samples, y * width + x, width, 1, strength);
                }
            }
        }
        for y in (0..height).step_by(BLOCK) {
            for x in (BLOCK..width).step_by(BLOCK) {
                if let Some(strength) = strength((x - 1, y), (x, y)) {
                    filter_edge(&mut plane.samples, y * width + x, 1, width, strength);
                }
            }
        }
    }
}

/// Filters the 8 lines across an edge, `start` being the first sample behind it, `across` the distance between the
/// samples of a line and `along` that between two lines.
fn filter_edge(samples: &mut [u8], start: usize, across: usize, along: usize, strength: i32) {
    for line in 0..BLOCK {
        let at = start + line * along;
        let places = [at - 2 * across, at - across, at, at + across];
        let values = places.map(|place| i32::from(samples[place]));
        for (place, value) in places.into_iter().zip(filter_line(values, strength)) {
            samples[place] = value;
        }
    }
}

fn filter_line([a, b, c, d]: [i32; 4], strength: i32) -> [u8; 4] {
    let step = (a - 4 * b + 4 * c - d) / 8;
    let size = (step.abs() - (2 * (step.abs() - strength)).max(0)).max(0);
    let inner = step.signum() * size;
    let limit = (inner / 2).abs();
    let outer = ((a - d) / 4).clamp(-limit, limit);
    [a - outer, b + inner, c - inner, d + outer].map(|value| value.clamp(0, 255) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_steps_are_smoothed_and_large_ones_stay() {
        // d = 3 * 10 / 8 = 3, d1 = 3, d2 = clip(-2, 1)
        assert_eq!(filter_line([100, 100, 110, 110], 4), [101, 103, 107, 109]);
        assert_eq!(filter_line([0, 0, 200, 200], 12), [0, 0, 200, 200]);
        assert_eq!(filter_line([70; 4], 12), [70; 4]);
    }

    #[test]
    fn only_edges_of_coded_macroblocks_are_filtered() {
        let mut planes = [(48, 16), (24, 8), (24, 8)].map(|(width, height)| Plane {
            samples: (0..width * height)
                .map(|at| if at % width / 8 % 2 == 0 { 100 } else { 104 })
                .collect(),
            width,
            height,
        });
        let before = planes.clone();
        filter(&mut planes, &[None, None, Some(8)], 3, |quantizer| quantizer);
        let changed = |plane: usize| -> Vec<usize> {
            let pairs = planes[plane].samples.iter().zip(&before[plane].samples);
            let width = planes[plane].width;
            pairs
                .take(width)
                .enumerate()
                .filter(|(_, (new, old))| new != old)
                .map(|(at, _)| at)
                .collect()
        };
        // the edges at 32 and 40 of luma, that at 16 of chroma; the outer samples are moved by d1 / 2 = 0
        assert_eq!(changed(0), [31, 32, 39, 40]);
        assert_eq!(changed(1), [15, 16]);
    }
}
