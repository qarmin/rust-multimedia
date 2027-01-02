//! Every prediction of a 4x4 luma block at once, for the choice between them.

use super::{LUMA_BLOCK_SIZE, LUMA_STRIDE};
use crate::codecs::webp_lossy::common::IntraMode;

pub(super) type Samples = [u8; 16];

const MODES: usize = 10;
/// The samples around a block: the left ones from the lowest up, the corner, then the eight above it and right of that.
const EDGE: usize = 13;
const CORNER: u8 = 4;
const ABOVE: u8 = CORNER + 1;
const LAST_ABOVE: usize = EDGE - 1;

/// Places in the table of values that the directional modes are put together from: means of two neighbours of the edge, weighted means of three, and the ends, where the last sample counts for the missing one.
const fn two(at: u8) -> u8 {
    at
}
const THREE: u8 = EDGE as u8 - 1;
const fn three(at: u8) -> u8 {
    THREE + at
}
const ABOVE_END: u8 = three(EDGE as u8 - 2);
const LEFT_END: u8 = ABOVE_END + 1;
const LOWEST: u8 = LEFT_END + 1;
const VALUES: usize = 32;

/// Predictions in the order of their modes in the file format.
const fn directional(mode: IntraMode) -> Option<[u8; 16]> {
    Some(match mode {
        IntraMode::VE => rows([three(CORNER), three(ABOVE), three(ABOVE + 1), three(ABOVE + 2)]),
        IntraMode::HE => columns([three(2), three(1), three(0), LEFT_END]),
        IntraMode::LD => diagonal(
            [three(5), three(6), three(7), three(8), three(9), three(10), ABOVE_END],
            true,
        ),
        IntraMode::RD => diagonal(
            [three(0), three(1), three(2), three(3), three(4), three(5), three(6)],
            false,
        ),
        IntraMode::VR => [
            two(4), two(5), two(6), two(7), three(3), three(4), three(5), three(6), three(2), two(4), two(5), two(6),
            three(1), three(3), three(4), three(5),
        ],
        IntraMode::VL => [
            two(5), two(6), two(7), two(8), three(5), three(6), three(7), three(8), two(6), two(7), two(8), three(9),
            three(6), three(7), three(8), three(10),
        ],
        IntraMode::HD => [
            two(3), three(3), three(4), three(5), two(2), three(2), two(3), three(3), two(1), three(1), two(2), three(2),
            two(0), three(0), two(1), three(1),
        ],
        IntraMode::HU => [
            two(2), three(1), two(1), three(0), two(1), three(0), two(0), LEFT_END, two(0), LEFT_END, LOWEST, LOWEST,
            LOWEST, LOWEST, LOWEST, LOWEST,
        ],
        IntraMode::DC | IntraMode::TM => return None,
    })
}

const fn rows(row: [u8; 4]) -> [u8; 16] {
    let mut out = [0; 16];
    let mut i = 0;
    while i < 16 {
        out[i] = row[i % 4];
        i += 1;
    }
    out
}

const fn columns(column: [u8; 4]) -> [u8; 16] {
    let mut out = [0; 16];
    let mut i = 0;
    while i < 16 {
        out[i] = column[i / 4];
        i += 1;
    }
    out
}

/// Equal values on the diagonals down to the left, or to the right.
const fn diagonal(values: [u8; 7], left: bool) -> [u8; 16] {
    let mut out = [0; 16];
    let mut i = 0;
    while i < 16 {
        let (x, y) = (i % 4, i / 4);
        out[i] = values[if left { x + y } else { 3 + x - y }];
        i += 1;
    }
    out
}

/// The prediction of every mode for the block at `at` of a macroblock with its border, by the `IntraMode` values.
#[inline(always)]
pub(super) fn predictions(macroblock: &[u8; LUMA_BLOCK_SIZE], at: usize) -> [Samples; MODES] {
    const PLACES: [(IntraMode, [u8; 16]); 8] = {
        const MODES: [IntraMode; 8] = [
            IntraMode::VE,
            IntraMode::HE,
            IntraMode::LD,
            IntraMode::RD,
            IntraMode::VR,
            IntraMode::VL,
            IntraMode::HD,
            IntraMode::HU,
        ];
        let mut places = [(IntraMode::VE, [0; 16]); 8];
        let mut i = 0;
        while i < MODES.len() {
            if let Some(indices) = directional(MODES[i]) {
                places[i] = (MODES[i], indices);
            }
            i += 1;
        }
        places
    };
    let corner = at - LUMA_STRIDE - 1;
    let mut edge = [0u8; EDGE];
    for (y, left) in edge[..usize::from(CORNER)].iter_mut().rev().enumerate() {
        *left = macroblock[corner + (y + 1) * LUMA_STRIDE];
    }
    edge[usize::from(CORNER)..].copy_from_slice(&macroblock[corner..][..EDGE - usize::from(CORNER)]);

    let wide = edge.map(u16::from);
    let mut values = [0u8; VALUES];
    for i in 0..EDGE - 1 {
        values[i] = ((wide[i] + wide[i + 1] + 1) >> 1) as u8;
    }
    for i in 0..EDGE - 2 {
        values[usize::from(THREE) + i] = ((wide[i] + 2 * wide[i + 1] + wide[i + 2] + 2) >> 2) as u8;
    }
    values[usize::from(ABOVE_END)] = ((wide[LAST_ABOVE - 1] + 3 * wide[LAST_ABOVE] + 2) >> 2) as u8;
    values[usize::from(LEFT_END)] = ((wide[1] + 3 * wide[0] + 2) >> 2) as u8;
    values[usize::from(LOWEST)] = edge[0];

    let mut out = [[0u8; 16]; MODES];
    for (mode, places) in &PLACES {
        for (out, &place) in out[*mode as usize].iter_mut().zip(places) {
            *out = values[usize::from(place) % VALUES];
        }
    }
    let above = &wide[usize::from(ABOVE)..][..4];
    let sum: u16 = wide[..4].iter().chain(above).sum();
    out[IntraMode::DC as usize] = [((sum + 4) >> 3) as u8; 16];
    for (y, row) in out[IntraMode::TM as usize].as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let slope = wide[3 - y] as i16 - wide[usize::from(CORNER)] as i16;
        for (out, &above) in row.iter_mut().zip(above) {
            *out = (above as i16 + slope).clamp(0, 255) as u8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codecs::webp_lossy::encoder::predict_subblock;

    #[test]
    fn equal_to_the_predictions_of_the_decoder() {
        let mut seed = 1u32;
        for _ in 0..200 {
            let mut macroblock = [0u8; LUMA_BLOCK_SIZE];
            for sample in &mut macroblock {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *sample = (seed >> 24) as u8;
            }
            let (x0, y0) = (5, 9);
            let all = predictions(&macroblock, y0 * LUMA_STRIDE + x0);
            for mode in super::super::modes::SUBBLOCK_MODES {
                let mut expected = macroblock;
                predict_subblock(&mut expected, mode, x0, y0);
                for (i, &sample) in all[mode as usize].iter().enumerate() {
                    assert_eq!(sample, expected[(y0 + i / 4) * LUMA_STRIDE + x0 + i % 4], "{mode:?} {i}");
                }
            }
        }
    }
}
