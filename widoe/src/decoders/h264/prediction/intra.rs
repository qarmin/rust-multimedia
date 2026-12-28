//! Prediction inside of a picture, clause 8.3.

use crate::decoders::h264::{
    fault::{Fault, Result},
    picture::{Coefficient, Sample},
};

/// Prediction of blocks of 4x4 and 8x8 samples, tables 8-2 and 8-3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    Vertical,
    Horizontal,
    Dc,
    DownLeft,
    DownRight,
    VerticalRight,
    HorizontalDown,
    VerticalLeft,
    HorizontalUp,
}

impl Direction {
    /// By the number in the stream.
    pub(crate) const ALL: [Self; 9] = [
        Self::Vertical,
        Self::Horizontal,
        Self::Dc,
        Self::DownLeft,
        Self::DownRight,
        Self::VerticalRight,
        Self::HorizontalDown,
        Self::VerticalLeft,
        Self::HorizontalUp,
    ];
}

impl Direction {
    /// Whether the samples are there that it needs.
    pub(crate) fn check(self, around: Around) -> Result<()> {
        let is_possible = match self {
            Self::Vertical | Self::DownLeft | Self::VerticalLeft => around.above,
            Self::Horizontal | Self::HorizontalUp => around.left,
            Self::Dc => true,
            Self::DownRight | Self::VerticalRight | Self::HorizontalDown => {
                around.left && around.above && around.corner
            }
        };
        if is_possible { Ok(()) } else { Err(NO_NEIGHBOURS) }
    }
}

/// Prediction of whole macroblocks, tables 8-4 and 8-5.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Whole {
    Vertical,
    Horizontal,
    Dc,
    Plane,
}

impl Whole {
    /// Whether the samples are there that it needs, those to the left by quarters of the height.
    pub(crate) fn check(self, has_left: [bool; 4], has_above: bool, has_corner: bool) -> Result<()> {
        let has_left = has_left == [true; 4];
        let is_possible = match self {
            Self::Vertical => has_above,
            Self::Horizontal => has_left,
            Self::Dc => true,
            Self::Plane => has_left && has_above && has_corner,
        };
        if is_possible { Ok(()) } else { Err(NO_NEIGHBOURS) }
    }
}

const NO_NEIGHBOURS: Fault = Fault::Invalid("H.264 intra prediction from samples that are not there");

const LARGEST_BLOCK: usize = 8;
/// Three sides, the corner and the last sample once more.
const LINE: usize = 3 * LARGEST_BLOCK + 2;

/// Samples around a block of `N` by `N`: those to the left from the bottom up, the corner, those above up to twice the
/// width of the block.
pub(crate) struct Edges<C, const N: usize> {
    line: [C; LINE],
    around: Around,
}

/// Neighbours of a block that may be used.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Around {
    pub(crate) left: bool,
    pub(crate) above: bool,
    pub(crate) above_right: bool,
    pub(crate) corner: bool,
}

#[inline(always)]
fn half<C: Coefficient>(a: C, b: C) -> C {
    a.plus(b).plus(C::new(1)).shifted::<1>()
}

#[inline(always)]
fn third<C: Coefficient>(a: C, b: C, c: C) -> C {
    a.plus(b).plus(b).plus(c).plus(C::new(2)).shifted::<2>()
}

impl<C: Coefficient, const N: usize> Edges<C, N> {
    /// `above` begins with the corner, `left` gives the sample next to a row. What is not usable is not looked at.
    #[inline(always)]
    pub(crate) fn new<S: Sample<Coefficient = C>>(around: Around, above: &[S], left: impl Fn(usize) -> S) -> Self {
        let mut line = [C::default(); LINE];
        if around.left {
            for row in 0..N {
                line[N - 1 - row] = C::new(left(row).get());
            }
        }
        if around.corner {
            line[N] = C::new(above[0].get());
        }
        if around.above {
            let count = if around.above_right { 2 * N } else { N };
            for (to, from) in line[N + 1..].iter_mut().zip(&above[1..=count]) {
                *to = C::new(from.get());
            }
            let last = line[N + count];
            line[N + 1 + count..].fill(last);
        }
        Self { line, around }
    }

    /// Clause 8.3.2.2.1.
    #[inline(always)]
    pub(crate) fn filtered(&self) -> Self {
        let from = &self.line;
        let mut line = [C::default(); LINE];
        line[0] = third(from[0], from[0], from[1]);
        for index in 1..LINE - 1 {
            line[index] = third(from[index - 1], from[index], from[index + 1]);
        }
        line[LINE - 1] = line[LINE - 2];
        let corner = from[N];
        if self.around.corner {
            line[N] = match (self.around.left, self.around.above) {
                (true, true) => line[N],
                (true, false) => third(from[N - 1], corner, corner),
                (false, _) => third(corner, corner, from[N + 1]),
            };
        } else {
            line[N - 1] = third(from[N - 2], from[N - 1], from[N - 1]);
            line[N + 1] = third(from[N + 1], from[N + 1], from[N + 2]);
        }
        Self {
            line,
            around: self.around,
        }
    }

    fn mean(&self, bit_depth: u32) -> C {
        let sum = |samples: &[C]| samples.iter().map(|sample| sample.get()).sum::<i32>();
        let (left, above) = (sum(&self.line[..N]), sum(&self.line[N + 1..=2 * N]));
        let count = N as i32;
        C::new(match (self.around.left, self.around.above) {
            (true, true) => (left + above + count) / (2 * count),
            (true, false) => (left + count / 2) / count,
            (false, true) => (above + count / 2) / count,
            (false, false) => 1 << (bit_depth - 1),
        })
    }

    /// Clauses 8.3.1.2.1 to 8.3.1.2.9 and 8.3.2.2.2 to 8.3.2.2.10. All slanted directions copy pieces of the line, whose
    /// neighbours are averaged in twos and threes.
    #[inline(always)]
    pub(crate) fn predict<S: Sample<Coefficient = C>>(
        &self,
        direction: Direction,
        bit_depth: u32,
        target: &mut [S],
        stride: usize,
    ) -> Result<()> {
        direction.check(self.around)?;
        let line = &self.line;
        let mut put = |row: usize, from: &[C]| {
            for (to, from) in target[row * stride..][..N].iter_mut().zip(&from[..N]) {
                *to = S::new(from.get());
            }
        };
        let mut halves = [C::default(); LINE];
        let mut thirds = [C::default(); LINE];
        for index in 1..LINE - 1 {
            halves[index] = half(line[index], line[index + 1]);
            thirds[index] = third(line[index - 1], line[index], line[index + 1]);
        }
        halves[0] = half(line[0], line[1]);
        // the lines that begin with the first sample above and with the one to the left
        let above = N + 1;
        match direction {
            Direction::Vertical => (0..N).for_each(|row| put(row, &line[above..])),
            Direction::Horizontal => (0..N).for_each(|row| put(row, &[line[N - 1 - row]; N])),
            Direction::Dc => {
                let mean = [self.mean(bit_depth); N];
                (0..N).for_each(|row| put(row, &mean));
            }
            Direction::DownLeft => (0..N).for_each(|row| put(row, &thirds[above + 1 + row..])),
            Direction::DownRight => (0..N).for_each(|row| put(row, &thirds[N - row..])),
            Direction::VerticalLeft => {
                for row in 0..N {
                    let start = above + row / 2;
                    put(
                        row,
                        if row % 2 == 0 {
                            &halves[start..]
                        } else {
                            &thirds[start + 1..]
                        },
                    );
                }
            }
            Direction::VerticalRight => {
                for row in 0..N {
                    let from = if row % 2 == 0 { &halves } else { &thirds };
                    let mut samples = [C::default(); N];
                    let slanted = row / 2;
                    for (column, sample) in samples[..slanted].iter_mut().enumerate() {
                        *sample = thirds[N + 1 + 2 * column - row];
                    }
                    samples[slanted..].copy_from_slice(&from[N..2 * N - slanted]);
                    put(row, &samples);
                }
            }
            Direction::HorizontalDown => {
                let mut mixed = [C::default(); LINE];
                for index in 0..N {
                    mixed[2 * index] = halves[index];
                    mixed[2 * index + 1] = thirds[index + 1];
                }
                mixed[2 * N..3 * N - 2].copy_from_slice(&thirds[N + 1..2 * N - 1]);
                (0..N).for_each(|row| put(row, &mixed[2 * (N - 1 - row)..]));
            }
            Direction::HorizontalUp => {
                let mut mixed = [line[0]; LINE];
                for index in 0..N - 1 {
                    let here = N - 1 - index;
                    mixed[2 * index] = halves[here - 1];
                    mixed[2 * index + 1] = third(line[here], line[here - 1], line[here.saturating_sub(2)]);
                }
                (0..N).for_each(|row| put(row, &mixed[2 * row..]));
            }
        }
        Ok(())
    }
}

/// Samples around a macroblock or its part of a plane of chroma.
pub(crate) struct WholeEdges<'a, S> {
    /// Begins with the corner.
    pub(crate) above: &'a [S],
    pub(crate) left: &'a [S],
    /// By quarters of the height.
    pub(crate) has_left: [bool; 4],
    pub(crate) has_above: bool,
    pub(crate) has_corner: bool,
}

/// Predicts a whole block, as wide as `above` and as high as `left`, clauses 8.3.3 and 8.3.4.
pub(crate) fn predict_whole<S: Sample>(
    edges: &WholeEdges<'_, S>,
    prediction: Whole,
    bit_depth: u32,
    target: &mut [S],
    stride: usize,
) -> Result<()> {
    let width = edges.above.len() - 1;
    let rows = target.chunks_mut(stride).zip(edges.left);
    prediction.check(edges.has_left, edges.has_above, edges.has_corner)?;
    match prediction {
        Whole::Vertical => {
            rows.for_each(|(row, _)| row[..width].copy_from_slice(&edges.above[1..]));
        }
        Whole::Horizontal => rows.for_each(|(row, &left)| row[..width].fill(left)),
        Whole::Dc => {
            const ROUNDED_BITS: u32 = 5;
            let sum = |samples: &[S]| samples.iter().map(|sample| sample.get()).sum::<i32>();
            let (left, above) = (sum(edges.left), sum(&edges.above[1..]));
            let has_left = edges.has_left == [true; 4];
            let mean = match (has_left, edges.has_above) {
                (true, true) => (left + above + 16) >> ROUNDED_BITS,
                (true, false) => (left + 8) >> (ROUNDED_BITS - 1),
                (false, true) => (above + 8) >> (ROUNDED_BITS - 1),
                (false, false) => 1 << (bit_depth - 1),
            };
            rows.for_each(|(row, _)| row[..width].fill(S::new(mean)));
        }
        Whole::Plane => plane(edges, (1 << bit_depth) - 1, target, stride),
    }
    Ok(())
}

/// Clauses 8.3.3.4 and 8.3.4.4.
fn plane<S: Sample>(edges: &WholeEdges<'_, S>, largest: i32, target: &mut [S], stride: usize) {
    /// Rounded slope from a weighted sum of differences.
    const fn slope(sum: i32, length: usize) -> i32 {
        let factor = if length == 16 { 5 } else { 34 };
        (factor * sum + 32) >> 6
    }
    let corner = edges.above[0];
    let weighted = |length: usize, at: &dyn Fn(usize) -> i32| -> i32 {
        // `at` counts from the corner
        let middle = length / 2;
        (1..=middle)
            .map(|step| step as i32 * (at(middle + step) - at(middle - step)))
            .sum()
    };
    let (width, height) = (edges.above.len() - 1, edges.left.len());
    let across = weighted(width, &|index| edges.above[index].get());
    let down = weighted(height, &|index| {
        if index == 0 { corner } else { edges.left[index - 1] }.get()
    });
    let (across, down) = (slope(across, width), slope(down, height));
    let base = 16 * (edges.left[height - 1].get() + edges.above[width].get()) + 16;
    for (y, row) in target.chunks_mut(stride).take(height).enumerate() {
        let start = base + down * (y as i32 - (height / 2 - 1) as i32) - across * (width / 2 - 1) as i32;
        for (x, sample) in row[..width].iter_mut().enumerate() {
            *sample = S::new(((start + across * x as i32) >> 5).clamp(0, largest));
        }
    }
}

/// Clause 8.3.4.1: every block of 4x4 samples of chroma has a mean of its own.
pub(crate) fn predict_chroma_dc<S: Sample>(edges: &WholeEdges<'_, S>, bit_depth: u32, target: &mut [S], stride: usize) {
    const BLOCK: usize = 4;
    let height = edges.left.len();
    let sum = |samples: &[S]| samples.iter().map(|sample| sample.get()).sum::<i32>();
    for y in (0..height).step_by(BLOCK) {
        let left = edges.has_left[y * 4 / height].then(|| sum(&edges.left[y..y + BLOCK]));
        for x in [0, BLOCK] {
            let above = edges.has_above.then(|| sum(&edges.above[1 + x..][..BLOCK]));
            // blocks along one edge only look at that one
            let (first, second) = match (x, y) {
                (0, 0) | (BLOCK.., BLOCK..) => (left, above),
                (0, _) => (left, None),
                _ => (above, None),
            };
            let mean = match (first, second, left.or(above)) {
                (Some(first), Some(second), _) => (first + second + 4) >> 3,
                (Some(only), None, _) | (None, Some(only), _) | (None, None, Some(only)) => (only + 2) >> 2,
                (None, None, None) => 1 << (bit_depth - 1),
            };
            for row in target[y * stride..].chunks_mut(stride).take(BLOCK) {
                row[x..x + BLOCK].fill(S::new(mean));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Around = Around {
        left: true,
        above: true,
        above_right: true,
        corner: true,
    };

    /// The equations of clause 8.3.1.2 as they are written, `p` takes column and row.
    fn expected(direction: Direction, p: &dyn Fn(i32, i32) -> i32, (x, y): (i32, i32), size: i32) -> i32 {
        let two = |a: i32, b: i32| (a + b + 1) >> 1;
        let three = |a: i32, b: i32, c: i32| (a + 2 * b + c + 2) >> 2;
        let left = |row: i32| p(-1, row.min(size - 1));
        let above = |column: i32| p(column.min(2 * size - 1), -1);
        match direction {
            Direction::DownLeft => three(above(x + y), above(x + y + 1), above(x + y + 2)),
            Direction::DownRight if x > y => three(above(x - y - 2), above(x - y - 1), above(x - y)),
            Direction::DownRight if x < y => three(left(y - x - 2), left(y - x - 1), left(y - x)),
            Direction::DownRight => three(above(0), above(-1), left(0)),
            Direction::VerticalRight => match 2 * x - y {
                -1 => three(left(0), left(-1), above(0)),
                sum if sum < 0 => three(left(y - 2 * x - 1), left(y - 2 * x - 2), left(y - 2 * x - 3)),
                sum if sum % 2 == 0 => two(above(x - y / 2 - 1), above(x - y / 2)),
                _ => three(above(x - y / 2 - 2), above(x - y / 2 - 1), above(x - y / 2)),
            },
            Direction::HorizontalDown => match 2 * y - x {
                -1 => three(left(0), left(-1), above(0)),
                sum if sum < 0 => three(above(x - 2 * y - 1), above(x - 2 * y - 2), above(x - 2 * y - 3)),
                sum if sum % 2 == 0 => two(left(y - x / 2 - 1), left(y - x / 2)),
                _ => three(left(y - x / 2 - 2), left(y - x / 2 - 1), left(y - x / 2)),
            },
            Direction::VerticalLeft if y % 2 == 0 => two(above(x + y / 2), above(x + y / 2 + 1)),
            Direction::VerticalLeft => three(above(x + y / 2), above(x + y / 2 + 1), above(x + y / 2 + 2)),
            Direction::HorizontalUp if x % 2 == 0 => two(left(y + x / 2), left(y + x / 2 + 1)),
            Direction::HorizontalUp => three(left(y + x / 2), left(y + x / 2 + 1), left(y + x / 2 + 2)),
            Direction::Vertical => above(x),
            Direction::Horizontal => left(y),
            Direction::Dc => ((0..size).map(|index| above(index) + left(index)).sum::<i32>() + size) / (2 * size),
        }
    }

    fn compare<const N: usize>() {
        let above: Vec<u8> = (0..=2 * N).map(|index| (index * index * 37 + 11) as u8).collect();
        let left: Vec<u8> = (0..N).map(|index| (index * 91 + 45) as u8).collect();
        let p = |x: i32, y: i32| {
            i32::from(if y < 0 {
                above[(x + 1) as usize]
            } else {
                left[y as usize]
            })
        };
        for direction in Direction::ALL {
            let mut target = [0_u8; 64];
            Edges::<i16, N>::new(ALL, &above, |row| left[row])
                .predict(direction, 8, &mut target, N)
                .unwrap();
            for y in 0..N {
                for x in 0..N {
                    let wanted = expected(direction, &p, (x as i32, y as i32), N as i32);
                    assert_eq!(i32::from(target[y * N + x]), wanted, "{direction:?} {x} {y}");
                }
            }
        }
    }

    #[test]
    fn directions_follow_the_equations() {
        compare::<4>();
        compare::<8>();
    }

    #[test]
    fn filtered_edges_end_with_their_last_sample_twice() {
        let above: Vec<u8> = (0..17).map(|index| if index == 16 { 100 } else { 60 }).collect();
        let mut target = [0_u8; 64];
        let edges = Edges::<i16, 8>::new(ALL, &above, |_| 60).filtered();
        edges.predict(Direction::DownLeft, 8, &mut target, 8).unwrap();
        // the last two samples became 70 and 90
        assert_eq!([target[53], target[62], target[63]], [60, 73, 85]);
    }

    #[test]
    fn missing_neighbours_are_noticed() {
        let around = Around {
            above: false,
            above_right: false,
            corner: false,
            ..ALL
        };
        let edges = Edges::<i16, 4>::new::<u8>(around, &[], |_| 90);
        let mut target = [0_u8; 16];
        assert_eq!(
            edges.predict(Direction::Vertical, 8, &mut target, 4),
            Err(NO_NEIGHBOURS)
        );
        edges.predict(Direction::Dc, 8, &mut target, 4).unwrap();
        assert_eq!(target, [90; 16]);
    }

    #[test]
    fn planes_go_on_with_their_slope() {
        let above: Vec<u8> = (0..17).map(|index| 40 + 2 * index).collect();
        let left: Vec<u8> = (0..16).map(|index| 43 + 3 * index).collect();
        let edges = WholeEdges {
            above: &above,
            left: &left,
            has_left: [true; 4],
            has_above: true,
            has_corner: true,
        };
        let mut target = [0_u8; 256];
        predict_whole(&edges, Whole::Plane, 8, &mut target, 16).unwrap();
        assert_eq!([target[0], target[15], target[255]], [45, 75, 120]);
    }

    #[test]
    fn blocks_of_chroma_have_their_own_means() {
        let above = [0_u8, 10, 10, 10, 10, 30, 30, 30, 30];
        let left = [50_u8, 50, 50, 50, 90, 90, 90, 90];
        let edges = WholeEdges {
            above: &above,
            left: &left,
            has_left: [true; 4],
            has_above: true,
            has_corner: true,
        };
        let mut target = [0_u8; 64];
        predict_chroma_dc(&edges, 8, &mut target, 8);
        assert_eq!([target[0], target[4], target[32], target[36]], [30, 30, 90, 60]);
    }
}
