//! Prediction from the samples around a block, ITU-T H.265 clause 8.4.4.2.

use crate::decoders::{common::with_avx2, hevc::format::Sample};

pub const PLANAR: u8 = 0;
pub const DC: u8 = 1;
/// Straight from the left and from above.
pub const HORIZONTAL: u8 = 10;
pub const VERTICAL: u8 = 26;
/// The first mode that starts from the row above.
const FIRST_FROM_ABOVE: u8 = 18;
const LARGEST_SIDE: usize = 32;
/// Both sides of the corner with twice the side of the block each.
pub const EDGE_LENGTH: usize = 4 * LARGEST_SIDE + 1;

/// Table 8-5, from mode 2 on.
const ANGLES: [i32; 33] = [
    32, 26, 21, 17, 13, 9, 5, 2, 0, -2, -5, -9, -13, -17, -21, -26, -32, -26, -21, -17, -13, -9, -5, -2, 0, 2, 5, 9,
    13, 17, 21, 26, 32,
];
/// Table 8-6, from mode 11 on.
const INVERSE_ANGLES: [i32; 15] = [
    -4096, -1638, -910, -630, -482, -390, -315, -256, -315, -390, -482, -630, -910, -1638, -4096,
];

/// The samples around a block in one line: from the lowest one on the left up to the corner, then to the right.
#[derive(Clone)]
pub struct Edge<S> {
    pub line: [S; EDGE_LENGTH],
}

/// What a stream or a plane asks for besides the mode.
#[derive(Clone, Copy, Debug)]
pub struct IntraStyle {
    pub depth: u32,
    /// Whether the edge may be smoothed.
    pub smooths_edge: bool,
    /// Whether a flat edge of a large block may become a straight line.
    pub smooths_strongly: bool,
    /// Whether the first row and column are adapted to the edge.
    pub softens_border: bool,
    /// The same for the two straight modes.
    pub softens_straight_border: bool,
}

/// Fills a square block at the start of `target`.
pub fn predict<S: Sample>(
    target: &mut [S],
    stride: usize,
    log2_side: usize,
    edge: &mut Edge<S>,
    mode: u8,
    style: IntraStyle,
) {
    let side = 1 << log2_side;
    if style.smooths_edge && needs_smoothing(mode, side) {
        smooth(&mut edge.line[..=4 * side], side, style);
    }
    let line = &edge.line[..=4 * side];
    match mode {
        PLANAR => predict_planar(target, stride, side, line),
        DC => predict_dc(target, stride, side, line, style),
        _ => predict_angular(target, stride, side, line, mode, style),
    }
}

/// Whether the edge is smoothed for a mode, for luma.
pub const fn needs_smoothing(mode: u8, side: usize) -> bool {
    let threshold = match side {
        8 => 7,
        16 => 1,
        32 => 0,
        _ => return false,
    };
    if mode == DC {
        return false;
    }
    let (across, down) = (mode.abs_diff(HORIZONTAL), mode.abs_diff(VERTICAL));
    let distance = if across < down { across } else { down };
    distance > threshold
}

/// Clause 8.4.4.2.3, for the edge of a block with this side.
pub fn smooth<S: Sample>(line: &mut [S], side: usize, style: IntraStyle) {
    let corner = line[2 * side].get();
    let (first, last) = (line[0].get(), line[4 * side].get());
    if style.smooths_strongly && side == LARGEST_SIDE {
        let limit = 1 << (style.depth - 5);
        let bend = |end: i32, middle: S| (corner + end - 2 * middle.get()).abs();
        if bend(last, line[3 * side]) < limit && bend(first, line[side]) < limit {
            for index in 1..2 * side as i32 {
                let mix = |end: i32| S::new(((64 - index) * corner + index * end + 32) >> 6);
                line[2 * side - index as usize] = mix(first);
                line[2 * side + index as usize] = mix(last);
            }
            return;
        }
    }
    let mut before = first;
    for index in 1..4 * side {
        let here = line[index].get();
        line[index] = S::new((before + 2 * here + line[index + 1].get() + 2) >> 2);
        before = here;
    }
}

fn predict_planar<S: Sample>(target: &mut [S], stride: usize, side: usize, line: &[S]) {
    with_avx2!(planar::<S: Sample>(target: &mut [S], stride: usize, side: usize, line: &[S]));
}

#[inline(always)]
fn planar<S: Sample>(target: &mut [S], stride: usize, side: usize, line: &[S]) {
    let above = &line[2 * side + 1..][..=side];
    let right = above[side].get();
    let below = line[side - 1].get();
    let shift = side.trailing_zeros() + 1;
    for (y, row) in target.chunks_mut(stride).take(side).enumerate() {
        let left = line[2 * side - 1 - y].get();
        let (from_above, from_below) = ((side - 1 - y) as i32, (y as i32 + 1) * below);
        for (x, (sample, above)) in row[..side].iter_mut().zip(above).enumerate() {
            let across = (side - 1 - x) as i32 * left + (x as i32 + 1) * right;
            *sample = S::new((across + from_above * above.get() + from_below + side as i32) >> shift);
        }
    }
}

fn predict_dc<S: Sample>(target: &mut [S], stride: usize, side: usize, line: &[S], style: IntraStyle) {
    let (left, above) = (&line[side..2 * side], &line[2 * side + 1..][..side]);
    let sum: i32 = left.iter().chain(above).map(|sample| sample.get()).sum();
    let mean = (sum + side as i32) >> (side.trailing_zeros() + 1);
    for row in target.chunks_mut(stride).take(side) {
        row[..side].fill(S::new(mean));
    }
    if style.softens_border && side < LARGEST_SIDE {
        for (sample, above) in target.iter_mut().zip(above) {
            *sample = S::new((above.get() + 3 * mean + 2) >> 2);
        }
        for (row, left) in target.chunks_mut(stride).zip(left.iter().rev()) {
            row[0] = S::new((left.get() + 3 * mean + 2) >> 2);
        }
        target[0] = S::new((left[side - 1].get() + 2 * mean + above[0].get() + 2) >> 2);
    }
}

fn predict_angular<S: Sample>(target: &mut [S], stride: usize, side: usize, line: &[S], mode: u8, style: IntraStyle) {
    with_avx2!(angular::<S: Sample>(
        target: &mut [S],
        stride: usize,
        side: usize,
        line: &[S],
        mode: u8,
        style: IntraStyle,
    ));
}

#[inline(always)]
fn angular<S: Sample>(target: &mut [S], stride: usize, side: usize, line: &[S], mode: u8, style: IntraStyle) {
    let is_from_above = mode >= FIRST_FROM_ABOVE;
    let angle = ANGLES[usize::from(mode) - 2];
    // the side that the mode starts from, behind room for samples of the other side
    let mut main = [S::default(); 3 * LARGEST_SIDE + 1];
    let corner = 2 * side;
    let from = |line: &[S], distance: i32| {
        let index = if is_from_above {
            corner as i32 + distance
        } else {
            corner as i32 - distance
        };
        line[index as usize]
    };
    if is_from_above {
        main[side..=3 * side].copy_from_slice(&line[corner..]);
    } else {
        for (to, &sample) in main[side..=3 * side].iter_mut().zip(line[..=corner].iter().rev()) {
            *to = sample;
        }
    }
    let last = (side as i32 * angle) >> 5;
    if last < -1 {
        let inverse = INVERSE_ANGLES[usize::from(mode) - 11];
        for index in last..=-1 {
            main[(side as i32 + index) as usize] = from(line, -((index * inverse + 128) >> 8));
        }
    }

    let softens = style.softens_straight_border && angle == 0 && side < LARGEST_SIDE;
    if is_from_above {
        for (y, row) in target.chunks_mut(stride).take(side).enumerate() {
            angular_row(&mut row[..side], &main, side, (y as i32 + 1) * angle);
        }
        if softens {
            for (row, left) in target.chunks_mut(stride).zip(line[side..corner].iter().rev()) {
                row[0] = soften(line[corner + 1], *left, line[corner], style.depth);
            }
        }
    } else {
        let mut turned = [[S::default(); LARGEST_SIDE]; LARGEST_SIDE];
        for (x, column) in turned[..side].iter_mut().enumerate() {
            angular_row(&mut column[..side], &main, side, (x as i32 + 1) * angle);
        }
        for (y, row) in target.chunks_mut(stride).take(side).enumerate() {
            for (sample, column) in row[..side].iter_mut().zip(&turned) {
                *sample = column[y];
            }
        }
        if softens {
            for (sample, above) in target[..side].iter_mut().zip(&line[corner + 1..]) {
                *sample = soften(line[corner - 1], *above, line[corner], style.depth);
            }
        }
    }
}

#[inline(always)]
fn angular_row<S: Sample>(row: &mut [S], main: &[S], side: usize, offset: i32) {
    let start = (side as i32 + (offset >> 5) + 1) as usize;
    let fraction = offset & 31;
    let near = &main[start..][..row.len()];
    if fraction == 0 {
        row.copy_from_slice(near);
        return;
    }
    let far = &main[start + 1..][..row.len()];
    for ((sample, near), far) in row.iter_mut().zip(near).zip(far) {
        *sample = S::new(((32 - fraction) * near.get() + fraction * far.get() + 16) >> 5);
    }
}

#[inline(always)]
fn soften<S: Sample>(straight: S, side: S, corner: S, depth: u32) -> S {
    S::new((straight.get() + ((side.get() - corner.get()) >> 1)).clamp(0, (1 << depth) - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STYLE: IntraStyle = IntraStyle {
        depth: 8,
        smooths_edge: true,
        smooths_strongly: true,
        softens_border: true,
        softens_straight_border: true,
    };

    fn ramp() -> Edge<u8> {
        Edge {
            line: std::array::from_fn(|index| index as u8),
        }
    }

    #[test]
    fn diagonal_modes_continue_the_edge() {
        let mut block = [0_u8; 16];
        predict(&mut block, 4, 2, &mut ramp(), 34, STYLE);
        // the row above starts at 9, the mode goes one to the right for each row
        assert_eq!(block, [10, 11, 12, 13, 11, 12, 13, 14, 12, 13, 14, 15, 13, 14, 15, 16]);
        predict(&mut block, 4, 2, &mut ramp(), 18, STYLE);
        assert_eq!(block, [8, 9, 10, 11, 7, 8, 9, 10, 6, 7, 8, 9, 5, 6, 7, 8]);
        predict(&mut block, 4, 2, &mut ramp(), 2, STYLE);
        assert_eq!(block, [6, 5, 4, 3, 5, 4, 3, 2, 4, 3, 2, 1, 3, 2, 1, 0]);
    }

    #[test]
    fn border_of_straight_modes() {
        let mut block = [0_u8; 16];
        predict(&mut block, 4, 2, &mut ramp(), VERTICAL, STYLE);
        assert_eq!(block[..4], [8, 10, 11, 12]);
        assert_eq!(block[12], 7);
    }

    #[test]
    fn flat_edges_give_flat_blocks() {
        for log2_side in 2..=5 {
            for mode in 0..35 {
                let mut block = [0_u8; 1024];
                let mut edge = Edge {
                    line: [77; EDGE_LENGTH],
                };
                predict(&mut block, 32, log2_side, &mut edge, mode, STYLE);
                let side = 1 << log2_side;
                assert!(
                    block
                        .chunks(32)
                        .take(side)
                        .all(|row| row[..side].iter().all(|&sample| sample == 77)),
                    "mode {mode} of {side}"
                );
            }
        }
    }
}
