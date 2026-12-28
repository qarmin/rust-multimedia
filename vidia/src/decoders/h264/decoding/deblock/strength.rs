//! How strongly edges are filtered, clause 8.7.2.1.

use super::kernel::STRONGEST;
use crate::decoders::h264::{
    decoding::canvas::{BLOCKS, Info},
    picture::{Motion, Vector},
};

/// Strengths of the four pieces of an edge.
pub(super) type Strengths = [u8; BLOCKS];

const INTRA: u8 = 3;
const CODED: u8 = 2;
const MOVED: u8 = 1;

/// A macroblock as the filter sees it.
#[derive(Clone, Copy)]
pub(super) struct Side<'a> {
    pub(super) info: &'a Info,
    pub(super) motion: &'a Motion,
    /// Predicted inside of the picture, or in a slice that counts like it.
    pub(super) is_intra: bool,
}

/// Quarter samples of the picture or of its fields from which on vectors differ.
#[derive(Debug, Clone, Copy)]
pub(super) struct Far {
    vertical: u32,
}

impl Far {
    pub(super) const fn new(is_field: bool) -> Self {
        Self {
            vertical: if is_field { 2 } else { 4 },
        }
    }

    #[inline(always)]
    const fn is_far(self, first: Vector, second: Vector) -> bool {
        const HORIZONTAL: u16 = 4;
        first.x.abs_diff(second.x) >= HORIZONTAL || first.y.abs_diff(second.y) as u32 >= self.vertical
    }

    /// Whether two blocks are predicted from different places.
    #[inline(always)]
    fn is_moved(self, first: &Motion, a: usize, second: &Motion, b: usize) -> bool {
        const fn quarter(block: usize) -> usize {
            block / 8 * 2 + block % 4 / 2
        }
        let of_first = [first.pictures[0][quarter(a)], first.pictures[1][quarter(a)]];
        let of_second = [second.pictures[0][quarter(b)], second.pictures[1][quarter(b)]];
        let [a0, a1] = [first.vectors[0][a], first.vectors[1][a]];
        let [b0, b1] = [second.vectors[0][b], second.vectors[1][b]];
        let straight = || self.is_far(a0, b0) || self.is_far(a1, b1);
        let crossed = || self.is_far(a0, b1) || self.is_far(a1, b0);
        let is_straight = of_first == of_second;
        let is_crossed = of_first == [of_second[1], of_second[0]];
        match (is_straight, is_crossed) {
            (true, true) => straight() && crossed(),
            (true, false) => straight(),
            (false, true) => crossed(),
            (false, false) => true,
        }
    }
}

/// Strength between two blocks in macroblocks of the same kind, neither of them intra.
#[inline(always)]
fn between(first: &Side<'_>, a: usize, second: &Side<'_>, b: usize, far: Far) -> u8 {
    if first.info.coded >> a & 1 != 0 || second.info.coded >> b & 1 != 0 {
        CODED
    } else {
        u8::from(far.is_moved(first.motion, a, second.motion, b)) * MOVED
    }
}

/// Along the edges inside of a macroblock, from the second one on; vertical ones first.
pub(super) fn inside(side: &Side<'_>, far: Far) -> [[Strengths; BLOCKS - 1]; 2] {
    if side.is_intra {
        return [[[INTRA; BLOCKS]; BLOCKS - 1]; 2];
    }
    let mut strengths = [[[0; BLOCKS]; BLOCKS - 1]; 2];
    let has_one_motion = side.motion.is_whole;
    if has_one_motion && side.info.coded == 0 {
        return strengths;
    }
    let is_strong = |a: usize, b: usize| {
        if has_one_motion {
            u8::from((side.info.coded >> a | side.info.coded >> b) & 1 != 0) * CODED
        } else {
            between(side, a, side, b, far)
        }
    };
    for edge in 0..BLOCKS - 1 {
        for piece in 0..BLOCKS {
            let right = piece * BLOCKS + edge + 1;
            strengths[0][edge][piece] = is_strong(right - 1, right);
            let lower = (edge + 1) * BLOCKS + piece;
            strengths[1][edge][piece] = is_strong(lower - BLOCKS, lower);
        }
    }
    strengths
}

/// Along the edge between two macroblocks, neither of them intra, whose blocks on both sides `blocks` tells.
#[inline(always)]
fn along(other: &Side<'_>, side: &Side<'_>, far: Far, blocks: impl Fn(usize) -> (usize, usize)) -> Strengths {
    if other.motion.is_whole && side.motion.is_whole {
        let moved = u8::from(far.is_moved(other.motion, 0, side.motion, 0)) * MOVED;
        return std::array::from_fn(|piece| {
            let (a, b) = blocks(piece);
            if (other.info.coded >> a | side.info.coded >> b) & 1 != 0 {
                CODED
            } else {
                moved
            }
        });
    }
    std::array::from_fn(|piece| {
        let (a, b) = blocks(piece);
        between(other, a, side, b, far)
    })
}

/// Along the left edge, next to a macroblock whose rows are the same.
pub(super) fn left(other: &Side<'_>, side: &Side<'_>, far: Far) -> Strengths {
    if other.is_intra || side.is_intra {
        return [STRONGEST; BLOCKS];
    }
    along(other, side, far, |row| (row * BLOCKS + 3, row * BLOCKS))
}

/// Along the upper edge. `is_frame` when both macroblocks are of a frame.
pub(super) fn upper(other: &Side<'_>, side: &Side<'_>, far: Far, is_frame: bool) -> Strengths {
    if other.is_intra || side.is_intra {
        return [if is_frame { STRONGEST } else { INTRA }; BLOCKS];
    }
    along(other, side, far, |column| (3 * BLOCKS + column, column))
}

/// Between a field and a frame macroblock, whose motion does not compare.
pub(super) fn mixed(other: &Side<'_>, a: usize, side: &Side<'_>, b: usize, is_vertical: bool) -> u8 {
    if other.is_intra || side.is_intra {
        if is_vertical { STRONGEST } else { INTRA }
    } else if other.info.coded >> a & 1 != 0 || side.info.coded >> b & 1 != 0 {
        CODED
    } else {
        MOVED
    }
}
