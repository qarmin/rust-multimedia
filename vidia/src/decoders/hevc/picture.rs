//! A picture during its decoding, and what stays of it for the pictures that refer to it.

use std::sync::Arc;

use crate::decoders::{
    common::arithmetic_writer::Cut,
    hevc::{
        arithmetic::Contexts,
        format::{Format, Sample},
        sequence::Sequence,
        shared::{RowsWriter, SharedRows},
        slice_header::SliceHeader,
    },
};

/// Side of the smallest block with a motion of its own, and of the smallest transform.
pub const LOG2_UNIT: u32 = 2;
/// Grid of edges that are filtered, and side of the smallest coding block.
pub const LOG2_CELL: u32 = 3;
/// Side of the blocks whose motion is kept for later pictures.
pub const LOG2_STORED_MOTION: u32 = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Vector {
    pub x: i16,
    pub y: i16,
}

/// How a block is predicted from other pictures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Motion {
    pub vectors: [Vector; 2],
    /// Index into both lists, negative for an unused one.
    pub references: [i8; 2],
    /// Number of the picture that the index means, the same in all slices.
    pub slots: [u8; 2],
}

pub const NO_SLOT: u8 = u8::MAX;
/// Of the picture in decoding.
pub const OWN_SLOT: u8 = NO_SLOT - 1;

impl Motion {
    /// Of a block with intra prediction.
    pub const NONE: Self = Self {
        vectors: [Vector { x: 0, y: 0 }; 2],
        references: [-1; 2],
        slots: [NO_SLOT; 2],
    };

    /// Of a block with inter prediction when nobody asks where its samples come from.
    pub const UNKNOWN: Self = Self {
        references: [0, -1],
        ..Self::NONE
    };

    #[inline]
    pub const fn is_intra(&self) -> bool {
        self.references[0] < 0 && self.references[1] < 0
    }

    #[inline]
    pub const fn uses(&self, list: usize) -> bool {
        self.references[list] >= 0
    }

    pub const fn drop_second(&mut self) {
        self.references[1] = -1;
        self.slots[1] = NO_SLOT;
        self.vectors[1] = Vector { x: 0, y: 0 };
    }

    pub const fn is_bidirectional(&self) -> bool {
        self.uses(0) && self.uses(1)
    }
}

static NO_MOTION: [Motion; 1024] = [Motion::NONE; 1024];

impl Default for Motion {
    fn default() -> Self {
        Self::NONE
    }
}

/// Motion for the prediction of vectors in later pictures, where lists have other pictures.
#[derive(Clone, Copy, Debug, Default)]
pub struct StoredMotion {
    pub vectors: [Vector; 2],
    pub orders: [i32; 2],
    pub is_used: [bool; 2],
    pub is_long_term: [bool; 2],
}

/// A picture that others refer to. Its rows may still be on the way.
pub struct Reference<F: Format> {
    pub planes: [Arc<SharedRows<F::Sample>>; 3],
    pub motion: Arc<SharedRows<StoredMotion>>,
    /// Picture order count.
    pub order: i32,
}

/// An entry of a list of references in a slice.
pub struct ListEntry<F: Format> {
    pub picture: Arc<Reference<F>>,
    pub is_long_term: bool,
    /// Whether it is the picture that the slice belongs to, whose finished part is only in [`Work`].
    pub is_current: bool,
    /// Tells pictures from each other that may have the same samples.
    pub slot: u8,
}

/// Sizes of a plane.
#[derive(Clone, Copy, Debug)]
pub struct PlaneSize {
    pub width: usize,
    pub height: usize,
    /// Shifts from positions in luma.
    pub across: u32,
    pub down: u32,
}

impl PlaneSize {
    pub fn all(sequence: &Sequence) -> [Self; 3] {
        let (width, height) = (sequence.width as usize, sequence.height as usize);
        let (across, down) = sequence.chroma_shifts();
        let chroma = if sequence.chroma_format == 0 {
            Self {
                width: 0,
                height: 0,
                across: 0,
                down: 0,
            }
        } else {
            Self {
                width: width >> across,
                height: height >> down,
                across,
                down,
            }
        };
        let luma = Self {
            width,
            height,
            across: 0,
            down: 0,
        };
        [luma, chroma, chroma]
    }
}

/// Samples before the last filter.
pub struct WorkPlane<S> {
    pub samples: Vec<S>,
    pub stride: usize,
    pub size: PlaneSize,
}

impl<S: Sample> WorkPlane<S> {
    fn new(size: PlaneSize, has_samples: bool) -> Self {
        let stride = size.width.next_multiple_of(64);
        let rows = if has_samples { size.height } else { 0 };
        Self {
            samples: vec![S::default(); stride * rows],
            stride,
            size,
        }
    }

    #[inline]
    pub fn at(&mut self, x: usize, y: usize) -> &mut [S] {
        &mut self.samples[y * self.stride + x..]
    }
}

/// Sample adaptive offset of one plane in one coding tree block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Offsets {
    #[default]
    None,
    /// The first of four bands, and their offsets.
    Bands(u8, [i16; 4]),
    /// Direction and offsets of the four shapes.
    Edges(EdgeClass, [i16; 4]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeClass {
    Horizontal,
    Vertical,
    Falling,
    Rising,
}

/// Parameters of the filters in a slice.
#[derive(Clone, Copy, Debug)]
pub struct SliceFilter {
    /// Raster address of the first block of the slice, which tells slices from each other.
    pub address: u32,
    pub beta_offset: i32,
    pub tc_offset: i32,
    pub filters_across: bool,
}

impl SliceFilter {
    pub const fn new(address: usize, header: &SliceHeader) -> Self {
        Self {
            address: address as u32,
            beta_offset: header.deblocking.beta,
            tc_offset: header.deblocking.tc,
            filters_across: header.filters_across,
        }
    }
}

/// Filters that may not change the samples of a cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Exemption {
    #[default]
    None,
    Deblocking,
    All,
}

/// What is known about a coding tree block.
#[derive(Clone, Copy, Debug, Default)]
pub struct TreeBlock {
    /// Index into the slices of the picture plus one, zero before the block is decoded.
    pub slice: u16,
    pub offsets: [Offsets; 3],
}

/// Cells along the side of the largest tree block.
pub const CELLS_OF_BLOCK: usize = 8;

/// What the blocks behind a tree block depend on.
#[derive(Clone)]
pub struct BlockState {
    pub contexts: Contexts,
    /// Mode of intra prediction and depth of the coding tree in the cells along the right edge, from above.
    pub right: [(u8, u8); CELLS_OF_BLOCK],
    /// Depths along the lower edge.
    pub below: [u8; CELLS_OF_BLOCK],
}

/// Everything about a picture that is only needed while it is decoded. Used again for the next one.
pub struct Work<F: Format> {
    /// Otherwise only errors matter: everything is read, but no samples are made.
    pub has_samples: bool,
    /// Whether the deblocking filter runs where the stream asks for it.
    pub smooths_edges: bool,
    /// Otherwise it is only known which blocks are predicted from other pictures, not from where.
    pub has_motion: bool,
    pub planes: [WorkPlane<F::Sample>; 3],
    /// The last row of every row of tree blocks before the filters, for intra prediction below it.
    pub last_rows: [Vec<F::Sample>; 3],
    /// Units in a row of the maps below.
    pub units: usize,
    /// Only for the rows of tree blocks that were reached, as most settings that are tried fail in the first ones.
    pub motion: Vec<Motion>,
    /// Whether a transform block of luma with coefficients covers a unit.
    pub is_coded: Vec<bool>,
    /// Mode of intra prediction in each unit.
    pub modes: Vec<u8>,
    pub cells: usize,
    /// Depth of the coding tree in each cell, and whether the unit there was skipped.
    pub trees: Vec<u8>,
    /// QP of luma for each cell.
    pub qp: Vec<i8>,
    pub exemptions: Vec<Exemption>,
    pub has_exempt: bool,
    /// Strength of the left edge of every cell for both of its units.
    pub vertical_edges: Vec<[u8; 2]>,
    /// Strength of the upper edge.
    pub horizontal_edges: Vec<[u8; 2]>,
    pub blocks: Vec<TreeBlock>,
    pub slices: Vec<SliceFilter>,
    /// Every block of the segment by the number of the next one, without samples.
    pub cuts: Vec<(u32, Cut)>,
    /// The same blocks in slices without prediction from other pictures, for those who go on behind one.
    pub states: Vec<BlockState>,
    is_new: bool,
}

impl<F: Format> Work<F> {
    /// Without samples only for pictures that have none.
    pub fn new(sequence: &Sequence, has_samples: bool) -> Self {
        let planes = PlaneSize::all(sequence).map(|size| WorkPlane::new(size, has_samples));
        let rows = sequence.rows() as usize;
        let kept = if has_samples { rows } else { 0 };
        let last_rows = std::array::from_fn(|plane: usize| vec![F::Sample::default(); planes[plane].stride * kept]);
        let units = (sequence.width >> LOG2_UNIT) as usize;
        let all_units = units * (sequence.height >> LOG2_UNIT) as usize;
        let cells = (sequence.width >> LOG2_CELL) as usize;
        let all_cells = cells * (sequence.height >> LOG2_CELL) as usize;
        Self {
            has_samples: true,
            smooths_edges: true,
            has_motion: true,
            planes,
            last_rows,
            units,
            motion: Vec::with_capacity(all_units),
            is_coded: vec![false; all_units],
            modes: vec![0; all_units],
            cells,
            trees: vec![0; all_cells],
            qp: vec![0; all_cells],
            exemptions: vec![Exemption::None; all_cells],
            has_exempt: false,
            vertical_edges: vec![[0; 2]; all_cells],
            horizontal_edges: vec![[0; 2]; all_cells],
            blocks: vec![TreeBlock::default(); rows * sequence.columns() as usize],
            slices: Vec::new(),
            cuts: Vec::new(),
            states: Vec::new(),
            is_new: true,
        }
    }

    /// Whether it has room for samples.
    pub fn fits(&self, has_samples: bool) -> bool {
        self.planes[0].samples.is_empty() != has_samples
    }

    /// Forgets the picture before.
    pub fn reset(&mut self) {
        // memory that was never used need not be touched, which counts where thousands of settings are tried
        if std::mem::take(&mut self.is_new) {
            return;
        }
        self.motion.clear();
        self.is_coded.fill(false);
        if self.has_exempt {
            self.exemptions.fill(Exemption::None);
            self.has_exempt = false;
        }
        self.vertical_edges.fill([0; 2]);
        self.horizontal_edges.fill([0; 2]);
        self.blocks.fill(TreeBlock::default());
        self.slices.clear();
    }

    /// Has to come before the motion in this row of tree blocks is used.
    #[inline]
    pub fn reach_row(&mut self, sequence: &Sequence, row: usize) {
        let below = ((row + 1) << sequence.log2_ctb).min(sequence.height as usize);
        let end = self.unit_at(0, below);
        // whole blocks are copied with long vectors
        while self.motion.len() < end {
            let count = NO_MOTION.len().min(end - self.motion.len());
            self.motion.extend_from_slice(&NO_MOTION[..count]);
        }
    }

    #[inline]
    pub const fn unit_at(&self, x: usize, y: usize) -> usize {
        (y >> LOG2_UNIT) * self.units + (x >> LOG2_UNIT)
    }

    #[inline]
    pub const fn cell_at(&self, x: usize, y: usize) -> usize {
        (y >> LOG2_CELL) * self.cells + (x >> LOG2_CELL)
    }

    /// Sets all units or cells of a block in one of the maps.
    #[inline]
    pub fn fill<T: Copy>(map: &mut [T], stride: usize, start: usize, (width, height): (usize, usize), value: T) {
        for row in map[start..].chunks_mut(stride).take(height) {
            row[..width].fill(value);
        }
    }
}

/// The finished picture on its way out, written row by row.
pub struct Output<F: Format> {
    pub planes: [RowsWriter<F::Sample>; 3],
    pub motion: RowsWriter<StoredMotion>,
}
