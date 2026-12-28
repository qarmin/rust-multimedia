//! The filter for edges of blocks in the finished picture: section 8.6 of the standard.

use super::{
    header::Profile,
    motion::Motion,
    transform::Transform,
    workspace::{LUMA_BLOCKS, Macroblock, Shape, Workspace},
};
use crate::decoders::common::{blocks::picture::Plane, interrupt};

/// Changes the samples next to an edge; tells whether the others of the segment are worth a look.
fn filter_pair(samples: &mut [u8], start: usize, across: usize, quantizer: i32) -> bool {
    let p: [i32; 8] = std::array::from_fn(|at| i32::from(samples[start + at * across - 4 * across]));
    let slope = |a: i32, b: i32, c: i32, d: i32| (2 * (a - d) - 5 * (b - c) + 4) >> 3;
    let a0 = slope(p[2], p[3], p[4], p[5]);
    if a0.abs() >= quantizer {
        return false;
    }
    let a1 = slope(p[0], p[1], p[2], p[3]).abs();
    let a2 = slope(p[4], p[5], p[6], p[7]).abs();
    let a3 = a1.min(a2);
    if a3 >= a0.abs() {
        return false;
    }
    let change = 5 * (a0.signum() * a3 - a0) / 8;
    let limit = (p[3] - p[4]) / 2;
    if limit == 0 {
        return false;
    }
    let change = change.clamp(limit.min(0), limit.max(0));
    samples[start - across] = (p[3] - change) as u8;
    samples[start] = (p[4] + change) as u8;
    true
}

/// Filters four samples along an edge, of which the third decides about the others.
pub(super) fn filter_segment(samples: &mut [u8], start: usize, across: usize, along: usize, quantizer: i32) {
    if filter_pair(samples, start + 2 * along, across, quantizer) {
        for at in [0, 1, 3] {
            filter_pair(samples, start + at * along, across, quantizer);
        }
    }
}

/// Which edges are filtered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rule {
    /// Those of whole blocks.
    Blocks,
    /// Also those within blocks with coefficients.
    Parts,
    /// Those with differences in motion or with coefficients.
    Differences,
}

/// Direction of an edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edge {
    /// Between a block and the one above.
    Top,
    Left,
}

struct Block<'w> {
    info: &'w Macroblock,
    number: usize,
    motion: Motion,
}

pub(super) struct Deblocking<'w> {
    pub(super) work: &'w Workspace,
    pub(super) profile: Profile,
    pub(super) rule: Rule,
    pub(super) quantizer: i32,
}

impl Deblocking<'_> {
    fn block(&self, plane: usize, (x, y): (usize, usize)) -> Block<'_> {
        let columns = self.work.size.0;
        if plane == 0 {
            let info = &self.work.macroblocks[y / 2 * columns + x / 2];
            let motion = self.work.motion[0].blocks[y * 2 * columns + x];
            return Block {
                info,
                number: y % 2 * 2 + x % 2,
                motion,
            };
        }
        let info = &self.work.macroblocks[y * columns + x];
        let motion = Motion {
            vector: info.chroma_vector,
            is_opposite: info.is_chroma_opposite,
            is_intra: false,
        };
        Block {
            info,
            number: LUMA_BLOCKS + plane - 1,
            motion,
        }
    }

    /// Which halves of the edge between two blocks are filtered.
    fn halves(&self, plane: usize, place: (usize, usize), edge: Edge) -> [bool; 2] {
        const ALL: [bool; 2] = [true; 2];
        if self.rule != Rule::Differences {
            return ALL;
        }
        let here = self.block(plane, place);
        let other_place = if edge == Edge::Top {
            (place.0, place.1 - 1)
        } else {
            (place.0 - 1, place.1)
        };
        let other = self.block(plane, other_place);
        if [&here, &other].iter().any(|block| block.info.is_intra(block.number)) || here.motion != other.motion {
            return ALL;
        }
        let mut coded = (here.info.coded[here.number], other.info.coded[other.number]);
        if self.profile != Profile::Advanced {
            const LAST_LUMA: usize = 3;
            let transform = if edge == Edge::Left && here.number == LAST_LUMA {
                // the encoder looked at the block above the one that is meant
                coded.1 = here.info.coded[1];
                here.info.transforms[1]
            } else {
                other.info.transforms[other.number]
            };
            let first = &self.work.macroblocks[0];
            if first.is_intra(0) && here.info.shape == Shape::One {
                return ALL;
            }
            if transform == Transform::Quarters || here.info.transforms[here.number] == Transform::Quarters {
                return ALL;
            }
        }
        match edge {
            Edge::Top => [coded.0 & 0b1000 | coded.1 & 0b0010, coded.0 & 0b0100 | coded.1 & 0b0001],
            Edge::Left => [coded.0 & 0b1000 | coded.1 & 0b0100, coded.0 & 0b0010 | coded.1 & 0b0001],
        }
        .map(|coded| coded != 0)
    }

    /// Which halves of the edge in the middle of a block are filtered.
    fn inner_halves(&self, plane: usize, place: (usize, usize), edge: Edge) -> [bool; 2] {
        let Block { info, number, .. } = self.block(plane, place);
        let (transform, coded) = (info.transforms[number], info.coded[number]);
        let (is_split, halves) = match edge {
            Edge::Top => (transform.splits_rows(), [0b1010, 0b0101]),
            Edge::Left => (transform.splits_columns(), [0b1100, 0b0011]),
        };
        halves.map(|half| is_split && coded & half != 0)
    }

    /// Filters a progressive picture or a field.
    pub(super) fn filter(&self, planes: &mut [Plane; 3]) {
        for (plane, out) in planes.iter_mut().enumerate() {
            if interrupt::requested() {
                return;
            }
            for edge in [Edge::Top, Edge::Left] {
                self.filter_edges(plane, out, edge, false);
                if self.rule != Rule::Blocks {
                    self.filter_edges(plane, out, edge, true);
                }
            }
        }
    }

    fn filter_edges(&self, plane: usize, out: &mut Plane, edge: Edge, is_inner: bool) {
        let per_macroblock = if plane == 0 { 2 } else { 1 };
        let (columns, rows) = self.work.size;
        let stride = out.width;
        let (across, along) = if edge == Edge::Top { (stride, 1) } else { (1, stride) };
        for y in 0..rows * per_macroblock {
            let starts_slice = y == 0 || y % per_macroblock == 0 && self.work.slice_starts[y / per_macroblock];
            if edge == Edge::Top && !is_inner && starts_slice {
                continue;
            }
            for x in 0..columns * per_macroblock {
                if edge == Edge::Left && !is_inner && x == 0 {
                    continue;
                }
                let halves = if is_inner {
                    self.inner_halves(plane, (x, y), edge)
                } else {
                    self.halves(plane, (x, y), edge)
                };
                let start = (y * stride + x) * 8 + if is_inner { 4 * across } else { 0 };
                for (half, _) in halves.into_iter().enumerate().filter(|&(_, is_filtered)| is_filtered) {
                    filter_segment(
                        &mut out.samples,
                        start + half * 4 * along,
                        across,
                        along,
                        self.quantizer,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_steps_are_flattened_and_large_ones_kept() {
        let line = |step: u8| [100, 100, 100, 100, 100 + step, 100 + step, 100 + step, 100 + step];
        let filter = |step: u8, quantizer: i32| {
            let mut samples = [line(step); 4].concat();
            filter_segment(&mut samples, 4, 1, 8, quantizer);
            samples[24..].to_vec()
        };
        assert_eq!(filter(8, 10), [100, 100, 100, 101, 107, 108, 108, 108]);
        assert_eq!(filter(40, 10), line(40));
    }
}
