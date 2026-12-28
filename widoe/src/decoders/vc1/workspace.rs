//! What is kept of the macroblocks of a picture while it is decoded.

use super::{
    coefficients::Edges,
    motion::{MotionField, Vector},
    transform::Transform,
};

pub(super) const BLOCKS: usize = 6;
pub(super) const LUMA_BLOCKS: usize = 4;

/// How a macroblock is predicted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Shape {
    #[default]
    One,
    /// A vector for each block.
    Four,
    /// One for each field.
    TwoFields,
    /// Two for each field, one half next to the other.
    FourInFields,
}

impl Shape {
    pub(super) const fn has_fields(self) -> bool {
        matches!(self, Self::TwoFields | Self::FourInFields)
    }
}

/// What later steps need to know of a macroblock.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Macroblock {
    /// One bit for each block, the first one lowest.
    pub(super) intra: u8,
    pub(super) shape: Shape,
    pub(super) transforms: [Transform; BLOCKS],
    /// Quarters of each block with coefficients, the first one in the highest of four bits.
    pub(super) coded: [u8; BLOCKS],
    pub(super) chroma_vector: Vector,
    pub(super) is_chroma_opposite: bool,
    /// Lines of the two fields are in separate blocks.
    pub(super) has_field_transform: bool,
    /// Edges to other macroblocks with this mark are smoothed.
    pub(super) is_smoothed: bool,
}

impl Macroblock {
    pub(super) const ALL_INTRA: u8 = 0b11_1111;

    pub(super) const fn is_intra(&self, block: usize) -> bool {
        self.intra >> block & 1 != 0
    }
}

#[derive(Default)]
pub(super) struct Workspace {
    /// Macroblocks of the picture.
    pub(super) size: (usize, usize),
    pub(super) macroblocks: Vec<Macroblock>,
    /// Vectors to the past and the future.
    pub(super) motion: [MotionField; 2],
    /// Of luma and both chroma planes.
    edges: [Vec<Edges>; 3],
    /// Which luma blocks of an intra picture have coefficients.
    pub(super) patterns: Vec<bool>,
    /// Values of intra blocks before they are smoothed and limited.
    pub(super) unlimited: [Vec<i16>; 3],
    /// Rows of macroblocks that begin a slice.
    pub(super) slice_starts: Vec<bool>,
    /// Macroblocks that are decoded.
    pub(super) done: Vec<bool>,
}

fn refill<T: Clone>(values: &mut Vec<T>, count: usize, value: T) {
    values.clear();
    values.resize(count, value);
}

impl Workspace {
    pub(super) fn reset(&mut self, size: (usize, usize), smooths: bool) {
        let count = size.0 * size.1;
        self.size = size;
        refill(&mut self.macroblocks, count, Macroblock::default());
        self.motion.iter_mut().for_each(|motion| motion.reset(size));
        let [luma, chroma @ ..] = &mut self.edges;
        refill(luma, count * LUMA_BLOCKS, Edges::NONE);
        for edges in chroma {
            refill(edges, count, Edges::NONE);
        }
        refill(&mut self.patterns, count * LUMA_BLOCKS, false);
        refill(&mut self.slice_starts, size.1, false);
        refill(&mut self.done, count, false);
        if smooths {
            let [luma, chroma @ ..] = &mut self.unlimited;
            luma.resize(count * 256, 0);
            for values in chroma {
                values.resize(count * 64, 0);
            }
        }
    }

    /// Plane of a block, its place among the blocks of that plane and their number in a row.
    const fn place(&self, (x, y): (usize, usize), block: usize) -> (usize, (usize, usize), usize) {
        if block < LUMA_BLOCKS {
            (0, (2 * x + block % 2, 2 * y + block / 2), 2 * self.size.0)
        } else {
            (block - LUMA_BLOCKS + 1, (x, y), self.size.0)
        }
    }

    /// Blocks at the left, above at the left and above.
    pub(super) fn edges_around(&self, macroblock: (usize, usize), block: usize, first_row: usize) -> [Edges; 3] {
        let (plane, (x, y), width) = self.place(macroblock, block);
        let first = if plane == 0 { 2 * first_row } else { first_row };
        let edges = &self.edges[plane];
        let get = |has_place: bool, back: usize| {
            if has_place {
                edges[y * width + x - back]
            } else {
                Edges::NONE
            }
        };
        [get(x > 0, 1), get(x > 0 && y > first, width + 1), get(y > first, width)]
    }

    pub(super) fn set_edges(&mut self, macroblock: (usize, usize), block: usize, value: Edges) {
        let (plane, (x, y), width) = self.place(macroblock, block);
        self.edges[plane][y * width + x] = value;
    }

    /// Whether a luma block has coefficients, from what its neighbors have.
    pub(super) fn predict_pattern(
        &mut self,
        macroblock: (usize, usize),
        block: usize,
        first_row: usize,
        differs: bool,
    ) -> bool {
        let (_, (x, y), width) = self.place(macroblock, block);
        let at = y * width + x;
        let has_top = y > 2 * first_row;
        let get = |has_place: bool, back: usize| has_place && self.patterns[at - back];
        let (left, corner, top) = (get(x > 0, 1), get(x > 0 && has_top, width + 1), get(has_top, width));
        let is_coded = differs ^ if corner == top { left } else { top };
        self.patterns[at] = is_coded;
        is_coded
    }
}
