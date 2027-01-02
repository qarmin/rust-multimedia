//! Coding quadtree and coding units, ITU-T H.265 clauses 7.3.8.4, 7.3.8.5 and 7.3.8.7.

use crate::decoders::{
    common::{Shade, bit_reader::BitReader},
    hevc::{
        context_tables::context,
        fault::Outcome,
        format::{Format, Sample},
        intra::{DC, HORIZONTAL, PLANAR, VERTICAL},
        picture::{Exemption, Motion, Vector, Work},
        slice_decoder::SliceDecoder,
        slice_header::SliceKind,
    },
};

/// How a coding unit is cut into prediction blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Partition {
    Whole,
    /// One above the other.
    Rows,
    Columns,
    Quarters,
    /// Unequal parts, the smaller one first or last.
    RowsUpper,
    RowsLower,
    ColumnsLeft,
    ColumnsRight,
}

impl Partition {
    /// Position and size of all parts, in quarters of the side.
    pub const fn parts(self) -> &'static [[usize; 4]] {
        match self {
            Self::Whole => &[[0, 0, 4, 4]],
            Self::Rows => &[[0, 0, 4, 2], [0, 2, 4, 2]],
            Self::Columns => &[[0, 0, 2, 4], [2, 0, 2, 4]],
            Self::Quarters => &[[0, 0, 2, 2], [2, 0, 2, 2], [0, 2, 2, 2], [2, 2, 2, 2]],
            Self::RowsUpper => &[[0, 0, 4, 1], [0, 1, 4, 3]],
            Self::RowsLower => &[[0, 0, 4, 3], [0, 3, 4, 1]],
            Self::ColumnsLeft => &[[0, 0, 1, 4], [1, 0, 3, 4]],
            Self::ColumnsRight => &[[0, 0, 3, 4], [3, 0, 1, 4]],
        }
    }

    /// Whether the second of two parts lies to the right of the first one.
    pub const fn is_side_by_side(self) -> bool {
        matches!(self, Self::Columns | Self::ColumnsLeft | Self::ColumnsRight)
    }

    pub const fn is_stacked(self) -> bool {
        matches!(self, Self::Rows | Self::RowsUpper | Self::RowsLower)
    }
}

/// A coding unit on its way through prediction and transforms.
#[derive(Clone, Copy, Debug)]
pub struct CodingUnit {
    pub x: usize,
    pub y: usize,
    pub log2_side: u32,
    pub partition: Partition,
    pub is_intra: bool,
    pub is_lossless: bool,
    /// Of the four quarters, all the same for a unit with one prediction block.
    pub luma_modes: [u8; 4],
    pub chroma_modes: [u8; 4],
    /// Whether the chroma mode is the one of luma, which allows the prediction across planes.
    pub follows_luma: [bool; 4],
    pub max_transform_depth: u32,
}

impl CodingUnit {
    pub const fn side(&self) -> usize {
        1 << self.log2_side
    }

    pub const fn is_whole(&self) -> bool {
        matches!(self.partition, Partition::Whole)
    }
}

/// Table 8-2, in front of the mode of luma.
const CHROMA_MODES: [u8; 4] = [PLANAR, VERTICAL, HORIZONTAL, DC];
/// Takes the place of a mode that luma has already.
const REPLACEMENT_MODE: u8 = 34;
/// Table 8-3: modes for planes with half the width but the whole height.
const NARROW_MODES: [u8; 35] = [
    0, 1, 2, 2, 2, 2, 3, 5, 7, 8, 10, 12, 13, 15, 17, 18, 19, 20, 21, 22, 23, 23, 24, 24, 25, 25, 26, 27, 27, 28, 28,
    29, 29, 30, 31,
];

/// Depth of the tree in the lower bits of the maps of cells, the rest tells skipped units.
const SKIPPED: u8 = 1 << 7;

impl<F: Format> SliceDecoder<'_, F> {
    pub fn decode_tree(&mut self, x: usize, y: usize, log2_side: u32, depth: u8) -> Outcome<()> {
        let sequence = self.slice.sequence;
        let side = 1 << log2_side;
        let (width, height) = (sequence.width as usize, sequence.height as usize);
        let can_split = log2_side > sequence.log2_smallest_coding;
        let is_split = if x + side <= width && y + side <= height && can_split {
            let context = self
                .neighbour_cells(x, y)
                .map(|cell| cell.is_some_and(|cell| cell & !SKIPPED > depth));
            let context = usize::from(context[0]) + usize::from(context[1]);
            self.arithmetic.bin(context::SPLIT_CODING + context)
        } else {
            can_split
        };
        self.start_groups(x, y, log2_side);
        if !is_split {
            return self.decode_unit(x, y, log2_side, depth);
        }
        let half = side / 2;
        for (x, y) in [(x, y), (x + half, y), (x, y + half), (x + half, y + half)] {
            if x < width && y < height {
                self.decode_tree(x, y, log2_side - 1, depth + 1)?;
            }
        }
        Ok(())
    }

    /// What is known about the units to the left and above.
    fn neighbour_cells(&self, x: usize, y: usize) -> [Option<u8>; 2] {
        let mask = (1 << self.slice.sequence.log2_ctb) - 1;
        let has_left = x & mask != 0 || self.neighbours.left;
        let has_above = y & mask != 0 || self.neighbours.above;
        [
            has_left.then(|| self.work.trees[self.work.cell_at(x - 1, y)]),
            has_above.then(|| self.work.trees[self.work.cell_at(x, y - 1)]),
        ]
    }

    fn start_groups(&mut self, x: usize, y: usize, log2_side: u32) {
        let set = self.slice.set;
        let log2_ctb = self.slice.sequence.log2_ctb;
        if log2_side + set.qp_depth.unwrap_or(0) >= log2_ctb {
            let mask = (1 << log2_ctb) - 1;
            let previous = self.qp.previous;
            // neighbours count only inside of the tree block
            let left = if x & mask == 0 {
                previous
            } else {
                i32::from(self.work.qp[self.work.cell_at(x - 1, y)])
            };
            let above = if y & mask == 0 {
                previous
            } else {
                i32::from(self.work.qp[self.work.cell_at(x, y - 1)])
            };
            self.qp.predicted = (left + above + 1) >> 1;
            self.qp.luma = self.qp.predicted;
            self.qp.is_delta_coded = false;
        }
        if let Some((depth, _)) = &self.slice.extension.chroma_qp_choice
            && log2_side + depth >= log2_ctb
        {
            self.qp.is_choice_coded = false;
        }
    }

    fn decode_unit(&mut self, x: usize, y: usize, log2_side: u32, depth: u8) -> Outcome<()> {
        let (sequence, set) = (self.slice.sequence, self.slice.set);
        let side = 1_usize << log2_side;
        let is_lossless = set.has_lossless_blocks && self.arithmetic.bin(context::LOSSLESS);
        let has_inter = self.slice.header.kind != SliceKind::Intra;
        let mut unit = CodingUnit {
            x,
            y,
            log2_side,
            partition: Partition::Whole,
            is_intra: true,
            is_lossless,
            luma_modes: [DC; 4],
            chroma_modes: [DC; 4],
            follows_luma: [false; 4],
            max_transform_depth: 0,
        };
        let is_skipped = has_inter && {
            let neighbours = self.neighbour_cells(x, y);
            let context = neighbours.iter().flatten().filter(|&&cell| cell & SKIPPED != 0).count();
            self.arithmetic.bin(context::SKIP + context)
        };
        let cells = side >> 3;
        let cell = self.work.cell_at(x, y);
        let stride = self.work.cells;
        let tree = depth | if is_skipped { SKIPPED } else { 0 };
        Work::<F>::fill(&mut self.work.trees, stride, cell, (cells, cells), tree);

        let mut exemption = if is_lossless { Exemption::All } else { Exemption::None };
        let mut palette = None;
        if is_skipped {
            unit.is_intra = false;
            self.decode_prediction(&unit, 0, true)?;
            if let Some(shade) = self.slice.shade {
                self.shade(&unit, shade);
            }
            self.mark_transform_edges(x, y, side);
        } else {
            unit.is_intra = !has_inter || self.arithmetic.bin(context::PREDICTION_MODE);
            if unit.is_intra && log2_side <= sequence.log2_largest_transform {
                let format = sequence.screen.palette;
                palette = format.filter(|_| self.arithmetic.bin(context::PALETTE_MODE));
            }
            if palette.is_none() {
                unit.partition = self.parse_partition(&unit);
            }
            if let Some(format) = palette {
                self.decode_palette(&unit, format)?;
                exemption = exemption.max(Exemption::Deblocking);
                self.fill_modes(x, y, side, DC);
                self.mark_transform_edges(x, y, side);
            } else if unit.is_intra {
                let pcm = sequence
                    .pcm
                    .filter(|pcm| unit.is_whole() && (pcm.log2_smallest..=pcm.log2_largest).contains(&log2_side));
                if let Some(pcm) = pcm
                    && self.arithmetic.terminate()
                {
                    self.copy_samples(&unit, pcm.depths)?;
                    if pcm.is_unfiltered {
                        exemption = Exemption::All;
                    }
                    self.fill_modes(x, y, side, DC);
                    self.mark_transform_edges(x, y, side);
                } else {
                    self.parse_intra_modes(&mut unit);
                    unit.max_transform_depth =
                        sequence.max_depth_intra + u32::from(unit.partition == Partition::Quarters);
                    self.decode_transforms(&unit)?;
                }
            } else {
                let mut is_merged = false;
                for part in 0..unit.partition.parts().len() {
                    is_merged = self.decode_prediction(&unit, part, false)?;
                }
                unit.max_transform_depth = sequence.max_depth_inter;
                let has_residual = unit.is_whole() && is_merged || {
                    // only told for units that could have been skipped otherwise
                    self.arithmetic.bin(context::ROOT_RESIDUAL)
                };
                if has_residual {
                    self.decode_transforms(&unit)?;
                } else {
                    self.mark_transform_edges(x, y, side);
                }
                self.mark_prediction_edges(&unit);
            }
        }
        if !unit.is_intra {
            self.fill_modes(x, y, side, DC);
        }
        self.qp.previous = self.qp.luma;
        Work::<F>::fill(&mut self.work.qp, stride, cell, (cells, cells), self.qp.luma as i8);
        if exemption != Exemption::None {
            Work::<F>::fill(&mut self.work.exemptions, stride, cell, (cells, cells), exemption);
            self.work.has_exempt = true;
        }
        Ok(())
    }

    /// `part_mode`, clause 9.3.3.7.
    fn parse_partition(&mut self, unit: &CodingUnit) -> Partition {
        let sequence = self.slice.sequence;
        let is_smallest = unit.log2_side == sequence.log2_smallest_coding;
        let arithmetic = &mut self.arithmetic;
        if unit.is_intra {
            let is_whole = !is_smallest || arithmetic.bin(context::PARTITION);
            return if is_whole {
                Partition::Whole
            } else {
                Partition::Quarters
            };
        }
        if arithmetic.bin(context::PARTITION) {
            return Partition::Whole;
        }
        let has_rows = arithmetic.bin(context::PARTITION + 1);
        if is_smallest {
            return if has_rows {
                Partition::Rows
            } else if unit.log2_side == 3 || arithmetic.bin(context::PARTITION + 2) {
                Partition::Columns
            } else {
                Partition::Quarters
            };
        }
        let equal = if has_rows { Partition::Rows } else { Partition::Columns };
        if !sequence.has_asymmetric_partitions || arithmetic.bin(context::PARTITION + 3) {
            return equal;
        }
        match (has_rows, arithmetic.bypass()) {
            (true, false) => Partition::RowsUpper,
            (true, true) => Partition::RowsLower,
            (false, false) => Partition::ColumnsLeft,
            (false, true) => Partition::ColumnsRight,
        }
    }

    /// Clauses 8.4.2 and 8.4.3.
    fn parse_intra_modes(&mut self, unit: &mut CodingUnit) {
        let parts = unit.partition.parts();
        let part_side = if parts.len() > 1 { unit.side() / 2 } else { unit.side() };
        let mut is_likely = [false; 4];
        for flag in &mut is_likely[..parts.len()] {
            *flag = self.arithmetic.bin(context::LIKELY_INTRA_MODE);
        }
        for (part, &is_likely) in is_likely[..parts.len()].iter().enumerate() {
            let (x, y) = (unit.x + part_side * (part % 2), unit.y + part_side * (part / 2));
            let mut candidates = self.likely_modes(x, y);
            let mode = if is_likely {
                let index = if self.arithmetic.bypass() {
                    1 + usize::from(self.arithmetic.bypass())
                } else {
                    0
                };
                candidates[index]
            } else {
                candidates.sort_unstable();
                let rest = self.arithmetic.bypass_bits(5) as u8;
                candidates
                    .iter()
                    .fold(rest, |mode, &candidate| mode + u8::from(mode >= candidate))
            };
            unit.luma_modes[part] = mode;
            self.fill_modes(x, y, part_side, mode);
        }
        if parts.len() == 1 {
            unit.luma_modes = [unit.luma_modes[0]; 4];
        }
        let format = self.slice.sequence.chroma_format;
        if format == 0 {
            return;
        }
        let count = if format == 3 { parts.len() } else { 1 };
        for part in 0..count {
            let luma = unit.luma_modes[part];
            let mode = if self.arithmetic.bin(context::CHROMA_INTRA_MODE) {
                let mode = CHROMA_MODES[self.arithmetic.bypass_bits(2) as usize];
                if mode == luma { REPLACEMENT_MODE } else { mode }
            } else {
                unit.follows_luma[part] = true;
                luma
            };
            unit.chroma_modes[part] = if format == 2 {
                NARROW_MODES[usize::from(mode)]
            } else {
                mode
            };
        }
        if count == 1 {
            unit.chroma_modes = [unit.chroma_modes[0]; 4];
            unit.follows_luma = [unit.follows_luma[0]; 4];
        }
    }

    /// `candModeList`, clause 8.4.2.
    fn likely_modes(&self, x: usize, y: usize) -> [u8; 3] {
        let mask = (1 << self.slice.sequence.log2_ctb) - 1;
        let has_left = x & mask != 0 || self.neighbours.left;
        let left = if has_left {
            self.work.modes[self.work.unit_at(x - 1, y)]
        } else {
            DC
        };
        // the row above the tree block does not count, so that nobody has to keep it
        let above = if y & mask != 0 {
            self.work.modes[self.work.unit_at(x, y - 1)]
        } else {
            DC
        };
        if left != above {
            let third = [PLANAR, DC, VERTICAL]
                .into_iter()
                .find(|&mode| mode != left && mode != above);
            return [left, above, third.unwrap_or(VERTICAL)];
        }
        if left < 2 {
            return [PLANAR, DC, VERTICAL];
        }
        [left, 2 + (left + 29) % 32, 2 + (left - 2 + 1) % 32]
    }

    fn fill_modes(&mut self, x: usize, y: usize, side: usize, mode: u8) {
        let start = self.work.unit_at(x, y);
        let stride = self.work.units;
        Work::<F>::fill(&mut self.work.modes, stride, start, (side >> 2, side >> 2), mode);
    }

    pub fn fill_motion(&mut self, x: usize, y: usize, (width, height): (usize, usize), motion: Motion) {
        let start = self.work.unit_at(x, y);
        let stride = self.work.units;
        Work::<F>::fill(&mut self.work.motion, stride, start, (width >> 2, height >> 2), motion);
    }

    /// Gives a unit samples and motion that no prediction makes.
    fn shade(&mut self, unit: &CodingUnit, shade: Shade) {
        const FAR: Vector = Vector { x: 256, y: 128 };
        let side = unit.side();
        let vector = match shade {
            Shade::Dark => Vector::default(),
            Shade::Bright => FAR,
        };
        let motion = Motion {
            vectors: [vector, Vector::default()],
            ..Motion::UNKNOWN
        };
        self.fill_motion(unit.x, unit.y, (side, side), motion);
        for (index, plane) in self.work.planes.iter_mut().enumerate() {
            let size = plane.size;
            if size.width == 0 {
                continue;
            }
            let sample = match shade {
                Shade::Dark => 0,
                Shade::Bright => (1 << self.slice.sequence.depths[usize::from(index > 0)]) - 1,
            };
            let stride = plane.stride;
            let samples = plane.at(unit.x >> size.across, unit.y >> size.down);
            for row in samples.chunks_mut(stride).take(side >> size.down) {
                row[..side >> size.across].fill(F::Sample::new(sample));
            }
        }
    }

    /// `pcm_sample()`: samples that are stored as they are.
    fn copy_samples(&mut self, unit: &CodingUnit, depths: [u32; 2]) -> Outcome<()> {
        let sizes = self.work.planes.each_ref().map(|plane| plane.size);
        let used = if self.slice.sequence.chroma_format == 0 { 1 } else { 3 };
        let places = |plane: usize| (unit.side() >> sizes[plane].across, unit.side() >> sizes[plane].down);
        let bits = (0..used)
            .map(|plane| {
                let (width, height) = places(plane);
                width * height * depths[usize::from(plane > 0)] as usize
            })
            .sum();
        let (bytes, end) = self.arithmetic.raw_bytes(bits)?;
        let mut reader = BitReader::new(bytes);
        let written = if self.work.has_samples { used } else { 0 };
        for plane in 0..written {
            let (width, height) = places(plane);
            let depth = depths[usize::from(plane > 0)];
            let shift = self.slice.sequence.depths[usize::from(plane > 0)] - depth;
            let target = &mut self.work.planes[plane];
            let stride = target.stride;
            let start = target.at(unit.x >> sizes[plane].across, unit.y >> sizes[plane].down);
            for row in start.chunks_mut(stride).take(height) {
                for sample in &mut row[..width] {
                    *sample = F::Sample::new((reader.read(depth) << shift) as i32);
                }
            }
        }
        self.arithmetic.start(end)
    }
}
