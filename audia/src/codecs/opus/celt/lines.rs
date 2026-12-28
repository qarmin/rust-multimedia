//! What happens to the lines of one band, as vectors.
#![expect(clippy::indexing_slicing, reason = "blocks follow from the size of the frame")]

use super::{form::Spread, tables::BLOCK_ORDERS};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

/// Lines of the widest band.
pub(super) const WIDEST: usize = 176;
const SMALLEST_ENERGY: f32 = 1e-15;

/// Sums and differences of neighbouring lines of each of the blocks.
pub(super) fn haar(lines: &mut [f32], blocks: usize) {
    for pair in lines.chunks_exact_mut(2 * blocks) {
        let (first, second) = pair.split_at_mut(blocks);
        for (first, second) in first.iter_mut().zip(second) {
            let (a, b) = (
                core::f32::consts::FRAC_1_SQRT_2 * *first,
                core::f32::consts::FRAC_1_SQRT_2 * *second,
            );
            *first = a + b;
            *second = a - b;
        }
    }
}

/// The place of a block among the gathered ones.
fn place_of(block: usize, blocks: usize, is_long: bool) -> usize {
    if is_long && blocks > 1 {
        BLOCK_ORDERS[blocks.ilog2() as usize - 1][block]
    } else {
        block
    }
}

/// Puts the lines of every block next to each other.
pub(super) fn gather(lines: &mut [f32], blocks: usize, is_long: bool) {
    let mut mixed = [0.0; WIDEST];
    let mixed = &mut mixed[..lines.len()];
    mixed.copy_from_slice(lines);
    let len = lines.len() / blocks;
    for block in 0..blocks {
        let to = &mut lines[place_of(block, blocks, is_long) * len..][..len];
        for (to, from) in to.iter_mut().zip(mixed[block..].iter().step_by(blocks)) {
            *to = *from;
        }
    }
}

/// The opposite of [`gather`].
pub(super) fn scatter(lines: &mut [f32], blocks: usize, is_long: bool) {
    let mut gathered = [0.0; WIDEST];
    let gathered = &mut gathered[..lines.len()];
    gathered.copy_from_slice(lines);
    let len = lines.len() / blocks;
    for block in 0..blocks {
        let from = &gathered[place_of(block, blocks, is_long) * len..][..len];
        for (to, from) in lines[block..].iter_mut().step_by(blocks).zip(from) {
            *to = *from;
        }
    }
}

pub(super) fn blocks_with_sound(lines: &[f32], blocks: u32) -> u32 {
    if blocks <= 1 {
        return 1;
    }
    let parts = lines.chunks_exact(lines.len() / blocks as usize);
    parts.enumerate().fold(0, |all, (block, part)| {
        all | u32::from(part.iter().any(|&line| line != 0.0)) << block
    })
}

/// Brings a vector to the length `gain`.
pub(super) fn normalize(lines: &mut [f32], gain: f32) {
    let energy = SMALLEST_ENERGY + lines.iter().map(|line| line * line).sum::<f32>();
    let factor = gain / energy.sqrt();
    for line in lines {
        *line *= factor;
    }
}

/// Turns pairs of lines, so that few pulses do not sound like single tones: section 4.3.4.3.
pub(super) fn smear(lines: &mut [f32], blocks: usize, pulses: usize, spread: Spread) {
    let factor = match spread {
        Spread::None => return,
        Spread::Light => 15,
        Spread::Normal => 10,
        Spread::Aggressive => 5,
    };
    let len = lines.len();
    if 2 * pulses >= len {
        return;
    }
    let gain = len as f32 / (len + factor * pulses) as f32;
    let angle = core::f32::consts::FRAC_PI_4 * gain * gain;
    let (sin, cos) = angle.sin_cos();
    // The square root of the length of a block, rounded.
    let mut wide = 0;
    if len >= 8 * blocks {
        wide = 1;
        while (wide * wide + wide) * blocks + blocks / 4 < len {
            wide += 1;
        }
    }
    for block in lines.chunks_exact_mut(len / blocks) {
        if wide > 0 {
            turn(block, wide, sin, cos);
        }
        turn(block, 1, cos, sin);
    }
}

fn turn(lines: &mut [f32], stride: usize, cos: f32, sin: f32) {
    let Some(pairs) = lines.len().checked_sub(stride) else {
        return;
    };
    let mut pair = |at: usize| {
        let (a, b) = (lines[at], lines[at + stride]);
        lines[at + stride] = cos * b + sin * a;
        lines[at] = cos * a - sin * b;
    };
    (0..pairs).for_each(&mut pair);
    (0..pairs.saturating_sub(stride)).rev().for_each(pair);
}

/// Turns the middle and the side channel into left and right, both with the length 1.
pub(super) fn merge(left: &mut [f32], right: &mut [f32], middle_gain: f32) {
    const SMALLEST: f32 = 6e-4;
    let mut both = 0.0;
    let mut side = 0.0;
    for (left, right) in left.iter().zip(&*right) {
        both += left * right;
        side += right * right;
    }
    let sum = middle_gain * middle_gain + side;
    let double = 2.0 * middle_gain * both;
    let energies = [sum - double, sum + double];
    if energies.iter().any(|&energy| energy < SMALLEST) {
        right.copy_from_slice(left);
        return;
    }
    let [left_gain, right_gain] = energies.map(|energy| 1.0 / energy.sqrt());
    for (left, right) in left.iter_mut().zip(right) {
        let (middle, side) = (middle_gain * *left, *right);
        *left = left_gain * (middle - side);
        *right = right_gain * (middle + side);
    }
}
