//! Transform tree and transform units, ITU-T H.265 clauses 7.3.8.8, 7.3.8.10 and 7.3.8.12 to 7.3.8.15.

use crate::decoders::hevc::{
    coding_unit::CodingUnit,
    context_tables::context,
    fault::{Fault, Outcome},
    format::Format,
    intra::{self, HORIZONTAL, IntraStyle, VERTICAL},
    picture::Work,
    residual::{ResidualBlock, ResidualKind, Scaler, Scan, parse_residual},
    residual_block::{Direction, accumulate, add_scaled, add_to, rotate, scale_skipped},
    slice_decoder::SliceDecoder,
    transform::{Precision, inverse_cosine, inverse_sine},
};

/// Which chroma blocks have coefficients: Cb and Cr, each with a second block below in 4:2:2.
type ChromaFlags = [[bool; 2]; 2];

/// A node of the transform tree.
#[derive(Clone, Copy)]
struct Node {
    x: usize,
    y: usize,
    log2_side: u32,
    depth: u32,
    /// Number among the four parts of its parent.
    index: usize,
    chroma: ChromaFlags,
}

/// A block of one plane, in samples of that plane.
#[derive(Clone, Copy)]
pub struct PlaneBlock {
    pub plane: usize,
    pub x: usize,
    pub y: usize,
    pub log2_side: usize,
    /// Of intra prediction.
    pub mode: u8,
}

/// `levelScale`, clause 8.6.2.
pub const LEVEL_SCALES: [i64; 6] = [40, 45, 51, 57, 64, 72];
/// Table 8-10, from 30 on.
const CHROMA_QP: [i32; 14] = [29, 30, 31, 32, 33, 33, 34, 34, 35, 35, 36, 36, 37, 37];

/// QP of a chroma plane from the one of luma with the offset of the plane.
pub fn chroma_qp(index: i32, chroma_format: u32) -> i32 {
    if chroma_format != 1 {
        index.min(51)
    } else if index < 30 {
        index
    } else {
        CHROMA_QP.get(index as usize - 30).copied().unwrap_or(index - 6)
    }
}

impl<F: Format> SliceDecoder<'_, F> {
    pub fn decode_transforms(&mut self, unit: &CodingUnit) -> Outcome<()> {
        let has_chroma = self.slice.sequence.chroma_format != 0;
        let root = Node {
            x: unit.x,
            y: unit.y,
            log2_side: unit.log2_side,
            depth: 0,
            index: 0,
            chroma: [[has_chroma, false]; 2],
        };
        self.decode_node(unit, root)
    }

    /// `node` has the flags of its parent.
    fn decode_node(&mut self, unit: &CodingUnit, mut node: Node) -> Outcome<()> {
        let sequence = self.slice.sequence;
        let format = sequence.chroma_format;
        let is_split_first = node.depth == 0 && !unit.is_whole() && (unit.is_intra || sequence.max_depth_inter == 0);
        let can_choose = node.log2_side <= sequence.log2_largest_transform
            && node.log2_side > sequence.log2_smallest_transform
            && node.depth < unit.max_transform_depth
            && !(unit.is_intra && is_split_first);
        let is_split = if can_choose {
            self.arithmetic
                .bin(context::SPLIT_TRANSFORM + 5 - node.log2_side as usize)
        } else {
            node.log2_side > sequence.log2_largest_transform || is_split_first
        };
        let parent = node.chroma;
        if node.log2_side > 2 && format != 0 || format == 3 {
            let has_second = format == 2 && (!is_split || node.log2_side == 3);
            for (flags, parent) in node.chroma.iter_mut().zip(parent) {
                *flags = [false; 2];
                if parent != [false; 2] {
                    let context = context::CHROMA_RESIDUAL + node.depth as usize;
                    flags[0] = self.arithmetic.bin(context);
                    flags[1] = has_second && self.arithmetic.bin(context);
                }
            }
        }
        if !is_split {
            let has_chroma = node.chroma != [[false; 2]; 2];
            let is_known = !unit.is_intra && node.depth == 0 && !has_chroma;
            let context = context::LUMA_RESIDUAL + usize::from(node.depth == 0);
            let has_luma = is_known || self.arithmetic.bin(context);
            return self.decode_transform_unit(unit, node, has_luma);
        }
        let half = 1 << (node.log2_side - 1);
        for index in 0..4 {
            let part = Node {
                x: node.x + half * (index % 2),
                y: node.y + half * (index / 2),
                log2_side: node.log2_side - 1,
                depth: node.depth + 1,
                index,
                chroma: node.chroma,
            };
            self.decode_node(unit, part)?;
        }
        Ok(())
    }

    fn decode_transform_unit(&mut self, unit: &CodingUnit, node: Node, has_luma: bool) -> Outcome<()> {
        let sequence = self.slice.sequence;
        let format = sequence.chroma_format;
        let has_chroma = node.chroma != [[false; 2]; 2];
        let mut has_transformed_colors = false;
        if has_luma || has_chroma {
            has_transformed_colors = self.slice.extension.screen.color_transform.is_some()
                && format == 3
                && (!unit.is_intra || unit.follows_luma == [true; 4])
                && self.arithmetic.bin(context::COLOR_TRANSFORM);
            self.parse_qp_delta()?;
            if has_chroma && !unit.is_lossless {
                self.parse_chroma_choice();
            }
        }
        let side = 1 << node.log2_side;
        if has_luma {
            let start = self.work.unit_at(node.x, node.y);
            let stride = self.work.units;
            Work::<F>::fill(&mut self.work.is_coded, stride, start, (side >> 2, side >> 2), true);
        }
        self.mark_transform_edges(node.x, node.y, side);

        // of the four parts of a unit with a mode for each
        let part = if node.depth == 0 {
            0
        } else {
            let half = unit.log2_side - 1;
            (node.y - unit.y) >> half << 1 | (node.x - unit.x) >> half
        };
        let luma = PlaneBlock {
            plane: 0,
            x: node.x,
            y: node.y,
            log2_side: node.log2_side as usize,
            mode: unit.luma_modes[part],
        };
        let predicts_across = has_luma
            && self.slice.extension.predicts_across_planes
            && format == 3
            && (!unit.is_intra || unit.follows_luma[part]);
        if has_transformed_colors {
            let chroma = |plane| PlaneBlock {
                plane,
                mode: unit.chroma_modes[part],
                ..luma
            };
            let has_levels = [has_luma, node.chroma[0][0], node.chroma[1][0]];
            return self.decode_transformed_colors(unit, [luma, chroma(1), chroma(2)], has_levels, predicts_across);
        }
        self.predict_intra(unit, luma);
        if has_luma {
            let kind = self.read_residual(unit, luma)?;
            self.finish_residual(unit, luma, kind);
            if predicts_across {
                self.scratch.luma_levels.copy_from_slice(&*self.scratch.levels);
            }
            self.add_residual(luma);
        }
        if format == 0 {
            return Ok(());
        }
        let (x, y, log2_side) = if format == 3 {
            (node.x, node.y, node.log2_side)
        } else if node.log2_side > 2 {
            (node.x, node.y, node.log2_side - 1)
        } else if node.index == 3 {
            // one chroma block for four luma blocks of 4x4
            (node.x - 4, node.y - 4, 2)
        } else {
            return Ok(());
        };
        let part = if format == 3 { part } else { 0 };
        for (flags, plane) in node.chroma.iter().zip(1..) {
            let scale = if predicts_across {
                self.parse_plane_scale(plane - 1)
            } else {
                0
            };
            let size = self.work.planes[plane].size;
            let blocks = if format == 2 { 2 } else { 1 };
            for (index, &has_levels) in flags[..blocks].iter().enumerate() {
                let block = PlaneBlock {
                    plane,
                    x: x >> size.across,
                    y: (y >> size.down) + (index << log2_side),
                    log2_side: log2_side as usize,
                    mode: unit.chroma_modes[part],
                };
                self.predict_intra(unit, block);
                if has_levels || scale != 0 {
                    self.read_block(unit, block, has_levels, scale)?;
                    self.add_residual(block);
                }
            }
        }
        Ok(())
    }

    /// The residual of a block, of which a part may come from luma.
    pub fn read_block(&mut self, unit: &CodingUnit, block: PlaneBlock, has_levels: bool, scale: i32) -> Outcome<()> {
        if has_levels {
            let kind = self.read_residual(unit, block)?;
            self.finish_residual(unit, block, kind);
        } else {
            self.scratch.levels[..1 << (2 * block.log2_side)].fill(F::Level::default());
        }
        if scale != 0 {
            let levels = &mut self.scratch.levels[..1 << (2 * block.log2_side)];
            add_scaled(levels, &*self.scratch.luma_levels, scale, self.slice.sequence.depths);
        }
        Ok(())
    }

    /// `delta_qp()` and the QP that follows, formula 8-283.
    pub fn parse_qp_delta(&mut self) -> Outcome<()> {
        const LONGEST_PREFIX: i32 = 5;
        if self.slice.set.qp_depth.is_none() || self.qp.is_delta_coded {
            return Ok(());
        }
        self.qp.is_delta_coded = true;
        let arithmetic = &mut self.arithmetic;
        let mut magnitude = 0;
        while magnitude < LONGEST_PREFIX && arithmetic.bin(context::QP_DELTA + usize::from(magnitude > 0)) {
            magnitude += 1;
        }
        if magnitude == LONGEST_PREFIX {
            let mut order = 0;
            while arithmetic.bypass() {
                magnitude += 1 << order;
                order += 1;
                if order > 7 {
                    return Err(Fault::Invalid("HEVC QP"));
                }
            }
            magnitude += arithmetic.bypass_bits(order) as i32;
        }
        let delta = if magnitude > 0 && arithmetic.bypass() {
            -magnitude
        } else {
            magnitude
        };
        let extra = 6 * (self.slice.sequence.depths[0] as i32 - 8);
        if delta < -(26 + extra / 2) || delta > 25 + extra / 2 {
            return Err(Fault::Invalid("HEVC QP"));
        }
        self.qp.luma = (self.qp.predicted + delta + 52 + 2 * extra) % (52 + extra) - extra;
        Ok(())
    }

    /// `chroma_qp_offset()`
    pub fn parse_chroma_choice(&mut self) {
        let Some((_, choices)) = &self.slice.extension.chroma_qp_choice else {
            return;
        };
        if !self.slice.header.chooses_chroma_qp || self.qp.is_choice_coded {
            return;
        }
        self.qp.is_choice_coded = true;
        let arithmetic = &mut self.arithmetic;
        self.qp.chroma_choice = if arithmetic.bin(context::CHROMA_QP_CHOICE) {
            let last = choices.len() - 1;
            let index = (0..last)
                .find(|_| !arithmetic.bin(context::CHROMA_QP_INDEX))
                .unwrap_or(last);
            choices[index]
        } else {
            [0; 2]
        };
    }

    /// `cross_comp_pred()`
    pub fn parse_plane_scale(&mut self, chroma: usize) -> i32 {
        const MOST: usize = 4;
        let arithmetic = &mut self.arithmetic;
        let magnitude = (0..MOST)
            .find(|bin| !arithmetic.bin(context::PLANE_SCALE + MOST * chroma + bin))
            .unwrap_or(MOST);
        if magnitude == 0 {
            return 0;
        }
        let scale = 1 << (magnitude - 1);
        if arithmetic.bin(context::PLANE_SIGN + chroma) {
            -scale
        } else {
            scale
        }
    }

    /// QP of a plane with the part for depths above 8 bits, clause 8.6.1.
    pub fn plane_qp(&self, plane: usize) -> i32 {
        const HIGHEST: i32 = 57;
        let depths = self.slice.sequence.depths;
        let header = self.slice.header;
        if plane == 0 {
            let extra = 6 * (depths[0] as i32 - 8);
            let qp = self.qp.luma + extra;
            return if self.has_transformed_colors {
                (qp + header.color_qp_offsets[0]).clamp(0, 51 + extra)
            } else {
                qp
            };
        }
        let extra = 6 * (depths[1] as i32 - 8);
        let offset = if self.has_transformed_colors {
            header.color_qp_offsets[plane]
        } else {
            header.chroma_qp_offsets[plane - 1]
        };
        let index = (self.qp.luma + offset + self.qp.chroma_choice[plane - 1]).clamp(-extra, HIGHEST);
        chroma_qp(index, self.slice.sequence.chroma_format) + extra
    }

    pub const fn precision(&self, plane: usize) -> Precision {
        let sequence = self.slice.sequence;
        Precision {
            depth: sequence.depths[if plane > 0 { 1 } else { 0 }],
            is_extended: sequence.range.extended_precision,
        }
    }

    fn read_residual(&mut self, unit: &CodingUnit, block: PlaneBlock) -> Outcome<ResidualKind> {
        let sequence = self.slice.sequence;
        let is_luma = block.plane == 0;
        let has_other_scans =
            unit.is_intra && (block.log2_side == 2 || block.log2_side == 3 && (is_luma || sequence.chroma_format == 3));
        let scan = match block.mode {
            6..=14 if has_other_scans => Scan::Vertical,
            22..=30 if has_other_scans => Scan::Horizontal,
            _ => Scan::Diagonal,
        };
        let straight = match block.mode {
            HORIZONTAL => Some(Direction::Horizontal),
            VERTICAL => Some(Direction::Vertical),
            _ => None,
        };
        let qp = self.plane_qp(block.plane) as usize;
        let scaling = sequence
            .scaling
            .as_ref()
            .map(|standard| self.slice.set.scaling.as_ref().unwrap_or(standard));
        let matrix = block.plane + if unit.is_intra { 0 } else { 3 };
        let residual = ResidualBlock {
            log2_side: block.log2_side,
            is_luma,
            is_intra: unit.is_intra,
            is_lossless: unit.is_lossless,
            scan,
            straight: straight.filter(|_| unit.is_intra),
            scaler: Scaler {
                factor: LEVEL_SCALES[qp % 6] << (qp / 6),
                matrix: scaling.map(|scaling| scaling.of(block.log2_side, matrix)),
            },
            precision: self.precision(block.plane),
        };
        let levels = &mut self.scratch.levels[..1 << (2 * block.log2_side)];
        levels.fill(F::Level::default());
        parse_residual(&mut self.arithmetic, &self.tools, &residual, levels)
    }

    /// From coefficients to samples of the residual.
    fn finish_residual(&mut self, unit: &CodingUnit, block: PlaneBlock, kind: ResidualKind) {
        if !self.work.has_samples {
            return;
        }
        let precision = self.precision(block.plane);
        let levels = &mut self.scratch.levels[..1 << (2 * block.log2_side)];
        let has_no_transform = kind.skips_transform || unit.is_lossless;
        if has_no_transform && unit.is_intra && block.log2_side == 2 && self.slice.sequence.range.rotates_skipped {
            rotate(levels);
        }
        if kind.skips_transform {
            scale_skipped(levels, block.log2_side, precision);
        } else if !unit.is_lossless {
            if unit.is_intra && block.plane == 0 && block.log2_side == 2 {
                inverse_sine(levels, precision);
            } else {
                inverse_cosine(levels, block.log2_side, kind.extent, precision);
            }
        }
        if let Some(direction) = kind.accumulates {
            accumulate(levels, block.log2_side, direction);
        }
    }

    pub fn add_residual(&mut self, block: PlaneBlock) {
        if !self.work.has_samples {
            return;
        }
        let highest = (1 << self.slice.sequence.depths[usize::from(block.plane > 0)]) - 1;
        let plane = &mut self.work.planes[block.plane];
        let stride = plane.stride;
        add_to::<F>(
            plane.at(block.x, block.y),
            stride,
            &*self.scratch.levels,
            block.log2_side,
            highest,
        );
    }

    pub fn predict_intra(&mut self, unit: &CodingUnit, block: PlaneBlock) {
        if !unit.is_intra || !self.work.has_samples {
            return;
        }
        self.gather_edge(block.plane, block.x, block.y, 1 << block.log2_side);
        let sequence = self.slice.sequence;
        let is_luma = block.plane == 0;
        let softens = is_luma && !sequence.screen.keeps_intra_borders;
        let style = IntraStyle {
            depth: sequence.depths[usize::from(!is_luma)],
            smooths_edge: !sequence.range.no_intra_smoothing && (is_luma || sequence.chroma_format == 3),
            smooths_strongly: is_luma && sequence.has_strong_smoothing,
            softens_border: softens,
            softens_straight_border: softens && !(sequence.range.implicit_rdpcm && unit.is_lossless),
        };
        let plane = &mut self.work.planes[block.plane];
        let stride = plane.stride;
        let target = plane.at(block.x, block.y);
        intra::predict(
            target,
            stride,
            block.log2_side,
            &mut self.scratch.edge,
            block.mode,
            style,
        );
    }
}
