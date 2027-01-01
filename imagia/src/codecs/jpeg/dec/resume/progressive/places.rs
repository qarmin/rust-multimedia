//! Which blocks of a damaged AC scan belong to which place: those in front of the damage count from the start, those behind it from the end, and the detail of every block has to go with what other scans tell about it.

use super::{
    super::super::{Frame, Geometry, Plane, Scan as Header},
    band::Blocks,
    evidence::{Evidence, LEARNED, bits_of, detail_of, step_of},
};
use crate::prelude::*;

/// The blocks of a component in the order of a scan of its own.
pub(super) struct Grid {
    /// Blocks of a row in the scan and in the plane.
    pub width: usize,
    pub stride: usize,
    pub height: usize,
}

impl Grid {
    pub(super) fn new(frame: &Frame, geo: &Geometry, widths: &[usize], header: &Header) -> Self {
        let component = header.comps[0];
        let c = &frame.comps[component];
        Self {
            width: (frame.width * c.h).div_ceil(geo.max_h * 8),
            stride: widths[component],
            height: (frame.height * c.v).div_ceil(geo.max_v * 8),
        }
    }

    pub(super) fn len(&self) -> usize {
        self.width * self.height
    }

    pub(super) fn at(&self, n: usize) -> usize {
        n / self.width * self.stride + n % self.width
    }
}

/// Blocks `from..from + count` of a scan belong to the places from `to` on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Part {
    pub from: usize,
    pub to: usize,
    pub count: usize,
}

/// The coefficients with half a wave over the width and the height of a block, by their place in the zigzag.
const ACROSS: u8 = 1;
const DOWN: u8 = 2;

struct Known<'a> {
    plane: &'a Plane,
    grid: &'a Grid,
}

impl Known<'_> {
    fn dc(&self, place: usize) -> i32 {
        self.plane.blocks[self.grid.at(place)][0].into()
    }

    /// How much darker the block behind is than the one before, in a row and in a column.
    fn slopes(&self, place: usize) -> (i32, i32) {
        let width = self.grid.width;
        let (column, last) = (place % width, self.grid.len() - 1);
        let above = if place < width { place } else { place - width };
        let below = if place + width > last { place } else { place + width };
        let (before, behind) = (place - column.min(1), place + usize::from(column + 1 < width));
        (self.dc(before) - self.dc(behind), self.dc(above) - self.dc(below))
    }

    fn detail(&self, place: usize) -> u8 {
        let (across, down) = self.slopes(place);
        detail_of(self.plane, self.grid.at(place), bits_of(across) + bits_of(down))
    }

    /// How many of the slopes inside a block of the scan have the direction of those between its neighbours, by [`AGREE`].
    fn agreement(&self, blocks: &Blocks, n: usize, place: usize) -> u8 {
        let mut sum = 0;
        for &(k, value) in blocks.of(n).iter().take_while(|&&(k, _)| k <= DOWN) {
            let (across, down) = self.slopes(place);
            let slope = if k == ACROSS { across } else { down };
            sum += slope.signum() * i32::from(value.signum());
        }
        (sum + AGREE) as u8
    }
}

/// A scan is read for so many times the blocks of the picture.
pub(super) const MOST_TIMES: usize = 2;
/// No slope agrees and none speaks against it.
const AGREE: i32 = 2;

/// The evidence for a block of the scan at a place.
struct Judge<'a> {
    known: Known<'a>,
    blocks: &'a Blocks,
    new: Vec<u8>,
    details: Vec<u8>,
    by_detail: Evidence,
    by_slope: Evidence,
}

impl Judge<'_> {
    fn learn(&mut self, parts: &[Part]) {
        let pairs = || {
            parts
                .iter()
                .flat_map(|part| (0..part.count).map(move |n| (part.from + n, part.to + n)))
        };
        self.by_detail = Evidence::of(pairs().map(|(n, place)| (self.new[n], self.details[place])));
        self.by_slope = Evidence::of(pairs().map(|(n, place)| self.slope(n, place)));
    }

    /// The agreement of the slopes, by how large they are.
    fn slope(&self, n: usize, place: usize) -> (u8, u8) {
        let (across, down) = self.known.slopes(place);
        (
            self.known.agreement(self.blocks, n, place),
            step_of(bits_of(across) + bits_of(down)),
        )
    }

    fn judge(&self, n: usize, place: usize) -> i64 {
        let (agreement, size) = self.slope(n, place);
        self.by_detail.for_block(self.new[n], self.details[place]) + self.by_slope.for_block(agreement, size)
    }
}

/// The end of the front and the place where the tail begins that `judge` has the most evidence for, when `read` units of a scan belong to `total` places.
pub(super) fn best_parts(read: usize, total: usize, judge: impl Fn(usize, usize) -> i64) -> (usize, usize) {
    // the best end of the front for every place behind it
    let (mut sum, mut best, mut end) = (0, 0, 0);
    let mut fronts = Vec::with_capacity(total + 1);
    fronts.push((0, 0));
    for place in 0..total {
        if place < read {
            sum += judge(place, place);
            if sum >= best {
                (best, end) = (sum, place + 1);
            }
        }
        fronts.push((best, end));
    }
    let (mut sum, mut most, mut start) = (0, best, total);
    // as many as are read at most: the next scan follows without its header
    let has_tail = read < MOST_TIMES * total;
    for place in (0..total).rev().take_while(|_| has_tail) {
        let Some(n) = (place + read).checked_sub(total) else {
            break;
        };
        sum += judge(n, place);
        // everything in the scan has one place
        let front = fronts[place.min(n)];
        if sum + front.0 > most {
            (most, start, end) = (sum + front.0, place, front.1);
        }
    }
    (end, start)
}

/// The parts of a damaged scan that are in their place; `has_end`: the last block of the scan is that of the picture.
pub(super) fn kept(blocks: &Blocks, plane: &Plane, grid: &Grid, has_end: bool) -> Vec<Part> {
    let (read, total) = (blocks.len(), grid.len());
    let whole = Part {
        from: 0,
        to: 0,
        count: read.min(total),
    };
    if (!has_end && read <= total) || (read == total && blocks.faults == 0) {
        return vec![whole];
    }
    let known = Known { plane, grid };
    let empty = || Evidence::of(core::iter::empty());
    let mut judge = Judge {
        blocks,
        new: (0..read)
            .map(|n| step_of(blocks.of(n).iter().map(|&(_, value)| bits_of(value.into())).sum()))
            .collect(),
        details: (0..total).map(|place| known.detail(place)).collect(),
        known,
        by_detail: empty(),
        by_slope: empty(),
    };
    let at_end = Part {
        from: read - whole.count,
        to: total - whole.count,
        count: whole.count,
    };
    let mut parts = [whole, at_end];
    for _ in 0..LEARNED {
        judge.learn(&parts);
        let (end, start) = best_parts(read, total, |n, place| judge.judge(n, place));
        parts = [
            Part {
                from: 0,
                to: 0,
                count: end,
            },
            Part {
                from: start + read - total,
                to: start,
                count: total - start,
            },
        ];
    }
    parts.to_vec()
}
