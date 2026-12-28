//! State of the picture being encoded: source, reconstruction and the grids the prediction depends on.

use std::cell::RefCell;

use crate::encoders::hevc::engine::{
    Effort,
    block::Block,
    cabac::Estimate,
    inter::{Motion, Pu},
    inter_unit::Hints,
    intra,
    pixel::Pixel,
    prediction::Scratch,
    rdoq::Room,
    reference::RefPlane,
};

pub const CTB_LOG2: usize = 6;
/// Side of the areas with a quantiser of their own, which blocks may exceed.
pub const ZONE_LOG2: usize = 5;
pub const MIN_CB_LOG2: usize = 3;
/// Sizes of coding blocks.
pub const CB_SIZES: usize = CTB_LOG2 - MIN_CB_LOG2 + 1;

const CHROMA_QP_TABLE: [i32; 14] = [29, 30, 31, 32, 33, 33, 34, 34, 35, 35, 36, 36, 37, 37];

pub struct TuData {
    pub log2: usize,
    pub luma_mode: u8,
    pub luma: Option<Vec<i16>>,
    pub cb: Option<Vec<i16>>,
    pub cr: Option<Vec<i16>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PartMode {
    Whole,
    Horizontal,
    Vertical,
}

pub struct PuInfo {
    pub merge_idx: Option<usize>,
    pub used: [bool; 2],
    pub mvd: [[i32; 2]; 2],
    pub mvp_flag: [usize; 2],
}

pub struct InterInfo {
    pub skip: bool,
    pub part: PartMode,
    pub pus: Vec<PuInfo>,
    pub root_cbf: bool,
}

pub struct CuData {
    pub inter: Option<InterInfo>,
    pub x: usize,
    pub y: usize,
    pub log2: usize,
    pub nxn: bool,
    pub chroma_mode: u8,
    pub chroma_index: u8,
    pub tus: Vec<TuData>,
}

impl CuData {
    pub fn has_levels(&self) -> bool {
        let mut units = self.tus.iter();
        units.any(|unit| unit.luma.is_some() || unit.cb.is_some() || unit.cr.is_some())
    }
}

pub struct Frame<'a, S> {
    pub width: usize,
    pub height: usize,
    pub w4: usize,
    /// Quantisers of the zones, row by row.
    pub zone_qps: &'a [i32],
    /// Differences of the quantisers of the zones to what a decoder expects, once all blocks are decided.
    pub zone_changes: Vec<i32>,
    /// Of the present zone or larger block.
    pub qp: i32,
    /// In squared differences of samples of this depth.
    pub lambda: f64,
    pub src: &'a [Vec<S>; 3],
    pub rec: [Vec<S>; 3],
    pub cells: Vec<Cell>,
    pub rate: Option<Estimate>,
    pub scratch: RefCell<Scratch>,
    /// For the choice of levels.
    pub room: RefCell<Room>,
    /// Vectors that the blocks around the present one found, by their depth.
    pub hints: [Hints; CB_SIZES],
    pub p_slice: bool,
    pub b_slice: bool,
    pub refs: [Option<&'a [RefPlane<S>; 3]>; 2],
    pub ref_poc: [i32; 2],
    pub poc: i32,
    pub col: Option<&'a ColField>,
    pub col_from_l0: bool,
    pub no_backward: bool,
    pub effort: Effort,
}

#[derive(Clone, Copy)]
pub struct Cell {
    pub done: bool,
    pub mode: u8,
    pub depth: u8,
    pub inter: bool,
    pub skip: bool,
    pub cbf: bool,
    pub tu: u32,
    pub pu: u32,
    /// What a decoder takes the quantiser for, which filters the edges with it. Only right once all blocks are decided.
    pub qp: i8,
    pub motion: Motion,
}

const EMPTY_CELL: Cell = Cell {
    done: false,
    mode: intra::DC,
    depth: 0,
    inter: false,
    skip: false,
    cbf: false,
    tu: u32::MAX,
    pu: u32::MAX,
    qp: 0,
    motion: Motion {
        used: [false; 2],
        mv: [[0; 2]; 2],
    },
};

pub fn chroma_qp(qp: i32) -> i32 {
    match qp {
        ..30 => qp,
        30..=43 => CHROMA_QP_TABLE[(qp - 30) as usize],
        _ => qp - 6,
    }
}

pub fn lambda_for(qp: i32) -> f64 {
    0.57 * 2f64.powf(f64::from(qp - 12) / 3.0)
}

fn zone_at(width: usize, x: usize, y: usize) -> usize {
    (y >> ZONE_LOG2) * width.div_ceil(1 << ZONE_LOG2) + (x >> ZONE_LOG2)
}

/// The mean quantiser of the zones that a block covers.
pub fn mean_qp(zone_qps: &[i32], (width, height): (usize, usize), (x, y): (usize, usize), log2: usize) -> i32 {
    let (mut sum, mut count) = (0, 0);
    for y in (y..height.min(y + (1 << log2))).step_by(1 << ZONE_LOG2) {
        for x in (x..width.min(x + (1 << log2))).step_by(1 << ZONE_LOG2) {
            sum += zone_qps[zone_at(width, x, y)];
            count += 1;
        }
    }
    (sum + count / 2) / count
}

/// Motion of a finished picture at 16x16 granularity, the source of temporal motion vector prediction.
pub struct ColField {
    pub poc: i32,
    pub ref_poc: [i32; 2],
    pub w16: usize,
    pub blocks: Vec<Option<Motion>>,
}

/// Reference pictures of both lists (picture order counts of the lists are distinct) and the current picture order count.
#[derive(Clone, Copy, Default)]
pub struct SliceRefs<'a, S> {
    pub lists: [Option<&'a [RefPlane<S>; 3]>; 2],
    pub col: Option<&'a ColField>,
    pub col_from_l0: bool,
    pub ref_poc: [i32; 2],
    pub poc: i32,
}

impl<'a, S: Pixel> Frame<'a, S> {
    pub fn new(
        width: usize,
        height: usize,
        zone_qps: &'a [i32],
        src: &'a [Vec<S>; 3],
        slice: SliceRefs<'a, S>,
        effort: Effort,
    ) -> Self {
        let (w4, h4) = (width / 4, height / 4);
        let rec = [
            vec![S::default(); width * height],
            vec![S::default(); width * height / 4],
            vec![S::default(); width * height / 4],
        ];
        Self {
            width,
            height,
            w4,
            zone_qps,
            zone_changes: vec![0; zone_qps.len()],
            qp: 0,
            lambda: 0.0,
            src,
            rec,
            cells: vec![EMPTY_CELL; w4 * h4],
            rate: None,
            scratch: RefCell::new(Scratch::new()),
            room: RefCell::new(Room::new()),
            hints: Default::default(),
            p_slice: slice.lists[0].is_some(),
            b_slice: slice.lists[1].is_some(),
            refs: slice.lists,
            ref_poc: slice.ref_poc,
            poc: slice.poc,
            col: slice.col,
            col_from_l0: slice.col_from_l0,
            effort,
            no_backward: slice
                .ref_poc
                .iter()
                .zip(slice.lists)
                .all(|(&p, l)| l.is_none() || p <= slice.poc),
        }
    }

    /// Bits count more in B pictures and less in key pictures, found by sizes at equal quality.
    const fn bit_worth(&self) -> f64 {
        match (self.p_slice, self.b_slice) {
            (_, true) => 1.2,
            (true, false) => 1.0,
            (false, false) => 0.8,
        }
    }

    /// The place of a zone among all of them, from the position of one of its samples.
    pub fn zone(&self, x: usize, y: usize) -> usize {
        zone_at(self.width, x, y)
    }

    /// The quantiser of a zone or of a larger block.
    pub fn qp_of(&self, x: usize, y: usize, log2: usize) -> i32 {
        mean_qp(self.zone_qps, (self.width, self.height), (x, y), log2)
    }

    pub fn enter_zone(&mut self, x: usize, y: usize, log2: usize) {
        self.qp = self.qp_of(x, y, log2);
        self.lambda = lambda_for(self.qp) * self.bit_worth() * S::ERROR_SCALE;
    }

    pub fn motion_field(&self) -> ColField {
        let (w16, h16) = (self.width.div_ceil(16), self.height.div_ceil(16));
        let blocks = (0..h16 * w16)
            .map(|i| {
                let c = self.cell((i % w16) * 16, (i / w16) * 16);
                (c.done && c.inter).then_some(c.motion)
            })
            .collect();
        ColField {
            poc: self.poc,
            ref_poc: self.ref_poc,
            w16,
            blocks,
        }
    }

    pub fn stride(&self, plane: usize) -> usize {
        if plane == 0 { self.width } else { self.width / 2 }
    }

    pub fn block_qp(&self, plane: usize) -> i32 {
        if plane == 0 { self.qp } else { chroma_qp(self.qp) }
    }

    pub fn cell(&self, x: usize, y: usize) -> &Cell {
        &self.cells[(y >> 2) * self.w4 + (x >> 2)]
    }

    pub fn set_cells(&mut self, x: usize, y: usize, size: usize, update: impl Fn(&mut Cell)) {
        self.set_rect(Pu::square(x, y, size), update);
    }

    pub fn set_rect(&mut self, pu: Pu, update: impl Fn(&mut Cell)) {
        for yy in (pu.y >> 2)..((pu.y + pu.h) >> 2) {
            for xx in (pu.x >> 2)..((pu.x + pu.w) >> 2) {
                update(&mut self.cells[yy * self.w4 + xx]);
            }
        }
    }

    /// Writes a block, given in rows without gaps, into the picture.
    pub fn store(&mut self, Block { plane, x, y, log2_side }: Block, samples: &[S]) {
        let side = 1 << log2_side;
        let stride = self.stride(plane);
        let rows = self.rec[plane][y * stride + x..].chunks_mut(stride);
        for (row, samples) in rows.zip(samples.chunks_exact(side)) {
            row[..side].copy_from_slice(samples);
        }
    }
}
