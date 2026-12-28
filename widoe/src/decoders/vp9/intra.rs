//! Intra prediction, VP9 bitstream specification, section 8.5.1.

use super::{
    block::{Mode, TransformSize},
    picture::{PlaneBuffer, Sample},
};

const MAX_SIDE: usize = 32;
/// The corner lies in front of the samples above.
const CORNER: usize = 1;

/// Where a prediction goes and what lies around it.
pub(super) struct Area {
    pub(super) x: usize,
    pub(super) y: usize,
    pub(super) size: TransformSize,
    pub(super) has_left: bool,
    pub(super) has_above: bool,
    /// Whether the block goes on to the right.
    pub(super) has_right: bool,
    /// Samples of the plane in whole 8x8 blocks.
    pub(super) plane_width: usize,
    pub(super) plane_height: usize,
}

/// Samples around a block.
struct Edge {
    /// The corner, then the samples above and those further to the right.
    above: [i32; CORNER + 2 * MAX_SIDE],
    left: [i32; MAX_SIDE],
}

impl Edge {
    fn new<S: Sample>(plane: &PlaneBuffer<S>, area: &Area, bit_depth: u8) -> Self {
        let side = 4 * area.size.units();
        let middle = 1 << (bit_depth - 1);
        let mut edge = Self {
            above: [middle - 1; CORNER + 2 * MAX_SIDE],
            left: [middle + 1; MAX_SIDE],
        };
        let start = area.y * plane.stride + area.x;
        if area.has_above {
            let has_more = area.has_right && area.size == TransformSize::T4x4;
            let wanted = if has_more { 2 * side } else { side };
            let count = wanted.min(area.plane_width - area.x);
            let row = &plane.samples[start - plane.stride..][..count];
            let above = &mut edge.above[CORNER..];
            above.iter_mut().zip(row).for_each(|(to, &from)| *to = from.into());
            let last = above[count - 1];
            above[count..2 * side].fill(last);
            edge.above[0] = if area.has_left {
                plane.samples[start - plane.stride - 1].into()
            } else {
                middle + 1
            };
        }
        if area.has_left {
            let rows = side.min(area.plane_height - area.y);
            let column = plane.samples[start - 1..].iter().step_by(plane.stride);
            let left = &mut edge.left;
            left.iter_mut()
                .zip(column)
                .take(rows)
                .for_each(|(to, &from)| *to = from.into());
            let last = left[rows - 1];
            left[rows..side].fill(last);
        }
        edge
    }
}

const fn average2(a: i32, b: i32) -> i32 {
    (a + b + 1) >> 1
}

const fn average3(a: i32, b: i32, c: i32) -> i32 {
    (a + 2 * b + c + 2) >> 2
}

fn average(sums: &[&[i32]]) -> i32 {
    let count = sums.iter().map(|samples| samples.len()).sum::<usize>() as i32;
    (sums.iter().copied().flatten().sum::<i32>() + count / 2) / count
}

/// Samples along the edge from the bottom left to the top right.
fn around(edge: &Edge, side: usize) -> [i32; 2 * MAX_SIDE + CORNER] {
    let mut line = [0; 2 * MAX_SIDE + CORNER];
    for (to, &from) in line.iter_mut().zip(edge.left[..side].iter().rev()) {
        *to = from;
    }
    line[side..=2 * side].copy_from_slice(&edge.above[..=side]);
    line
}

fn directional<const N: usize>(edge: &Edge, mode: Mode) -> [[i32; N]; N] {
    let above = &edge.above[CORNER..];
    let left = &edge.left[..N];
    let mut block = [[0; N]; N];
    match mode {
        Mode::D45 => {
            let filtered: [i32; 2 * MAX_SIDE] = std::array::from_fn(|index| {
                if index + 2 < 2 * N {
                    average3(above[index], above[index + 1], above[index + 2])
                } else {
                    above[2 * N - 1]
                }
            });
            for (row, line) in block.iter_mut().enumerate() {
                line.copy_from_slice(&filtered[row..][..N]);
            }
        }
        Mode::D63 => {
            for (row, line) in block.iter_mut().enumerate() {
                for (from, to) in above[row / 2..].windows(3).zip(line) {
                    *to = if row % 2 == 0 {
                        average2(from[0], from[1])
                    } else {
                        average3(from[0], from[1], from[2])
                    };
                }
            }
        }
        Mode::D207 => {
            // two values for each step down, then the last sample on and on
            let mut line = [left[N - 1]; 2 * MAX_SIDE + MAX_SIDE];
            for index in 0..N - 1 {
                line[2 * index] = average2(left[index], left[index + 1]);
                line[2 * index + 1] = average3(left[index], left[index + 1], left[(index + 2).min(N - 1)]);
            }
            for (row, to) in block.iter_mut().enumerate() {
                to.copy_from_slice(&line[2 * row..][..N]);
            }
        }
        Mode::D135 => {
            let line = around(edge, N);
            for (row, to) in block.iter_mut().enumerate() {
                let from = &line[N - 1 - row..];
                for (to, from) in to.iter_mut().zip(from.windows(3)) {
                    *to = average3(from[0], from[1], from[2]);
                }
            }
        }
        Mode::D117 => {
            let line = around(edge, N);
            let corner = N;
            for column in 0..N {
                let at = corner + column;
                block[0][column] = average2(line[at], line[at + 1]);
                block[1][column] = average3(line[at - 1], line[at], line[at + 1]);
            }
            for row in 2..N {
                let at = corner - row;
                block[row][0] = average3(line[at], line[at + 1], line[at + 2]);
                let (before, now) = block.split_at_mut(row);
                now[0][1..].copy_from_slice(&before[row - 2][..N - 1]);
            }
        }
        _ => {
            let line = around(edge, N);
            let corner = N;
            for row in 0..N {
                let at = corner - row;
                block[row][0] = average2(line[at - 1], line[at]);
                block[row][1] = average3(line[at - 1], line[at], line[at + 1]);
                if row == 0 {
                    for column in 2..N {
                        let at = corner + column - 1;
                        block[0][column] = average3(line[at - 1], line[at], line[at + 1]);
                    }
                } else {
                    let (before, now) = block.split_at_mut(row);
                    now[0][2..].copy_from_slice(&before[row - 1][..N - 2]);
                }
            }
        }
    }
    block
}

fn predict_block<S: Sample, const N: usize>(edge: &Edge, area: &Area, mode: Mode, bit_depth: u8) -> [[S; N]; N] {
    let above = &edge.above[CORNER..][..N];
    let left = &edge.left[..N];
    let max = (1 << bit_depth) - 1;
    let sample = |value| S::clamped(value, max);
    match mode {
        Mode::Dc => {
            let value = match (area.has_above, area.has_left) {
                (true, true) => average(&[above, left]),
                (true, false) => average(&[above]),
                (false, true) => average(&[left]),
                (false, false) => 1 << (bit_depth - 1),
            };
            [[sample(value); N]; N]
        }
        Mode::Vertical => [std::array::from_fn(|column| sample(above[column])); N],
        Mode::Horizontal => std::array::from_fn(|row| [sample(left[row]); N]),
        Mode::TrueMotion => std::array::from_fn(|row| {
            let difference = left[row] - edge.above[0];
            std::array::from_fn(|column| sample(above[column] + difference))
        }),
        _ => directional::<N>(edge, mode).map(|row| row.map(sample)),
    }
}

pub(super) fn predict<S: Sample>(plane: &mut PlaneBuffer<S>, area: &Area, mode: Mode, bit_depth: u8) {
    fn run<S: Sample, const N: usize>(plane: &mut PlaneBuffer<S>, area: &Area, mode: Mode, bit_depth: u8) {
        let edge = Edge::new(plane, area, bit_depth);
        let block = predict_block::<S, N>(&edge, area, mode, bit_depth);
        let rows = plane.samples[area.y * plane.stride + area.x..].chunks_mut(plane.stride);
        for (to, from) in rows.zip(&block) {
            to[..N].copy_from_slice(from);
        }
    }
    match area.size {
        TransformSize::T4x4 => run::<S, 4>(plane, area, mode, bit_depth),
        TransformSize::T8x8 => run::<S, 8>(plane, area, mode, bit_depth),
        TransformSize::T16x16 => run::<S, 16>(plane, area, mode, bit_depth),
        TransformSize::T32x32 => run::<S, 32>(plane, area, mode, bit_depth),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Samples above are 100 and more, those to the left 200 and more, the corner is 150.
    fn edge() -> Edge {
        Edge {
            above: std::array::from_fn(|index| if index == 0 { 150 } else { 99 + index as i32 }),
            left: std::array::from_fn(|index| 200 + index as i32),
        }
    }

    #[test]
    fn directions_follow_the_specification() {
        let block = |mode| directional::<4>(&edge(), mode);
        assert_eq!(block(Mode::D45)[0], [101, 102, 103, 104]);
        assert_eq!(block(Mode::D45)[3], [104, 105, 106, 107]);
        assert_eq!(block(Mode::D63)[0], [101, 102, 103, 104]);
        assert_eq!(block(Mode::D207)[0], [201, 201, 202, 202]);
        assert_eq!(block(Mode::D207)[3], [203; 4]);
        let corner = average3(200, 150, 100);
        assert_eq!(block(Mode::D135)[0][0], corner);
        assert_eq!(block(Mode::D135)[2][2], corner);
        assert_eq!(block(Mode::D135)[1][0], average3(150, 200, 201));
        assert_eq!(block(Mode::D117)[0][0], average2(150, 100));
        assert_eq!(block(Mode::D117)[1][0], corner);
        assert_eq!(block(Mode::D117)[2][0], average3(150, 200, 201));
        assert_eq!(block(Mode::D117)[2][1], average2(150, 100));
        assert_eq!(block(Mode::D153)[0][..2], [average2(200, 150), corner]);
        assert_eq!(block(Mode::D153)[0][2], average3(150, 100, 101));
        assert_eq!(block(Mode::D153)[1][1], average3(150, 200, 201));
        assert_eq!(block(Mode::D153)[1][2], average2(200, 150));
    }
}
