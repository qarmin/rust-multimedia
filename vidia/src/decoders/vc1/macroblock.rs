//! Decodes the macroblocks of progressive pictures: sections 7.1.3 and 7.1.4 of the standard.

use super::{
    coefficients::{PlainSizes, Quantizer},
    compensation::View,
    frame::{Coding as PictureCoding, FrameHeader, Kind},
    header::{Parsed, Profile, Sequence, Tools, malformed},
    interlaced::Fields,
    motion::{self, Bounds, Motion, Vector, read_difference},
    picture::{Picture, QuantizerPlan, Smoothing},
    reference::Reference,
    tables::{Tables, TransformChoice},
    workspace::{BLOCKS, LUMA_BLOCKS, Macroblock, Shape, Workspace},
};
use crate::decoders::common::{
    blocks::{bits::BitReader, picture::Plane},
    interrupt,
};

pub(super) const FORWARD: usize = 0;
pub(super) const BACKWARD: usize = 1;

/// References of a picture and what it needs of them.
#[derive(Clone, Copy, Default)]
pub(super) struct References<'a> {
    /// The past and the future picture.
    pub(super) views: [Option<View<'a>>; 2],
    pub(super) future: Option<&'a Reference>,
    /// Only for fields.
    pub(super) fields: Option<&'a Fields<'a>>,
}

/// Samples of a predicted macroblock.
pub(super) struct Prediction {
    pub(super) luma: [u8; 256],
    pub(super) chroma: [[u8; 64]; 2],
}

/// Quantizer and pattern of a macroblock that has coefficients.
#[derive(Clone, Copy)]
pub(super) struct Residual {
    /// Blocks with coefficients, the first one in the highest of six bits.
    pub(super) pattern: u8,
    pub(super) quantizer: Quantizer,
    pub(super) predicts_ac: bool,
    /// For the first coded inter block, or for all if it is that of the picture.
    pub(super) transform: Option<TransformChoice>,
}

/// Decodes the macroblocks of one slice, or of a picture without slices.
pub(super) struct SliceDecoder<'a> {
    pub(super) tables: &'a Tables,
    pub(super) sequence: &'a Sequence,
    pub(super) tools: &'a Tools,
    pub(super) header: &'a FrameHeader,
    pub(super) picture: &'a Picture,
    pub(super) references: References<'a>,
    pub(super) rounds_down: bool,
    pub(super) work: &'a mut Workspace,
    pub(super) planes: &'a mut [Plane; 3],
    pub(super) bits: BitReader<'a>,
    pub(super) sizes: PlainSizes,
    pub(super) first_row: usize,
    /// Of the current macroblock.
    pub(super) place: (usize, usize),
}

impl SliceDecoder<'_> {
    pub(super) fn is_advanced(&self) -> bool {
        self.sequence.profile == Profile::Advanced
    }

    /// Without them the blocks are only read.
    pub(super) const fn has_samples(&self) -> bool {
        !self.planes[0].samples.is_empty()
    }

    pub(super) const fn index(&self) -> usize {
        self.place.1 * self.work.size.0 + self.place.0
    }

    /// Decodes rows up to `end`.
    pub(super) fn decode(&mut self, end: usize) -> Parsed<()> {
        let (columns, rows) = self.work.size;
        for y in self.first_row..end.min(rows) {
            if interrupt::requested() {
                return malformed(interrupt::STOPPED);
            }
            for x in 0..columns {
                self.place = (x, y);
                self.macroblock()?;
                if self.bits.is_overread() {
                    return malformed("end of the data of a VC-1 picture");
                }
                let index = self.index();
                self.work.done[index] = true;
            }
            if self.tools.sync_markers && self.picture.kind != Kind::Bidirectional && y + 1 < rows {
                self.sync_marker();
            }
        }
        if self.is_advanced() {
            // the data ends with a one
            self.bits.skip(1);
        }
        if self.bits.remaining() >= 8 && !self.bits.is_rest_zero() {
            malformed("data behind the last macroblock of a VC-1 picture")
        } else {
            Ok(())
        }
    }

    /// Bytes to find the next row again.
    fn sync_marker(&mut self) {
        const SHORT: u32 = 0xAA;
        if self.bits.flag() {
            return;
        }
        let used = self.bits.position() as u32 % 8;
        self.bits.skip((8 - used) % 8);
        let payload = if self.bits.read(24) == SHORT { 5 } else { 11 };
        self.bits.skip(8 * payload);
    }

    fn macroblock(&mut self) -> Parsed<()> {
        match (self.picture.kind, self.picture.coding) {
            (Kind::Intra | Kind::BidirectionalIntra, _) => self.intra(),
            (Kind::Predicted, PictureCoding::Progressive) => self.predicted(),
            (Kind::Bidirectional, PictureCoding::Progressive) => self.bidirectional(),
            (_, PictureCoding::InterlacedFrame) => self.interlaced_frame(),
            (_, PictureCoding::Fields) => self.field(),
        }
    }

    fn intra(&mut self) -> Parsed<()> {
        let index = self.index();
        let has_field_transform = self.picture.field_transforms.mark(&mut self.bits, index);
        let differs = self.pattern_from(&self.tables.intra_pattern)?;
        let mut pattern = differs & 0b11;
        for block in 0..LUMA_BLOCKS {
            let differs = differs >> (BLOCKS - 1 - block) & 1 != 0;
            let is_coded = self.work.predict_pattern(self.place, block, self.first_row, differs);
            pattern |= u8::from(is_coded) << (BLOCKS - 1 - block);
        }
        let predicts_ac = self.picture.ac_prediction.mark(&mut self.bits, index);
        let is_smoothed = match &self.picture.smoothing {
            Smoothing::None => false,
            Smoothing::All => true,
            Smoothing::Marked(marks) => marks.mark(&mut self.bits, index),
        };
        let quantizer = self.quantizer()?;
        let info = Macroblock {
            intra: Macroblock::ALL_INTRA,
            has_field_transform,
            is_smoothed,
            ..Macroblock::default()
        };
        self.work.macroblocks[index] = info;
        self.work
            .motion
            .iter_mut()
            .for_each(|motion| motion.fill(self.place, Motion::INTRA));
        self.blocks(Residual {
            pattern,
            quantizer,
            predicts_ac,
            transform: None,
        })
    }

    pub(super) fn pattern_from(&mut self, table: &crate::decoders::common::blocks::bits::CodeTable<u8>) -> Parsed<u8> {
        match table.read(&mut self.bits) {
            Some(pattern) => Ok(pattern),
            None => malformed("VC-1 pattern of coded blocks"),
        }
    }

    pub(super) fn inter_pattern(&mut self) -> Parsed<u8> {
        self.pattern_from(&self.tables.inter_patterns[self.picture.pattern_table])
    }

    pub(super) const fn picture_quantizer(&self) -> Quantizer {
        Quantizer {
            size: self.picture.quantizer,
            has_half_step: self.picture.has_half_step,
            is_uniform: self.picture.is_uniform,
        }
    }

    /// Of the current macroblock, with coefficients or intra.
    pub(super) fn quantizer(&mut self) -> Parsed<Quantizer> {
        const ESCAPE: u32 = 7;
        const COARSEST: i32 = 31;
        let whole = self.picture_quantizer();
        let (columns, rows) = self.work.size;
        let (x, y) = self.place;
        // the half step belongs to the quantizer of the picture, not to another one of the same size
        let (size, is_other) = match self.picture.quantizer_plan {
            QuantizerPlan::Constant => return Ok(whole),
            QuantizerPlan::Edges {
                left,
                top,
                right,
                bottom,
                quantizer,
            } => {
                let is_edge = left && x == 0 || top && y == 0 || right && x + 1 == columns || bottom && y + 1 == rows;
                if is_edge {
                    (i32::from(quantizer), true)
                } else {
                    (whole.size, false)
                }
            }
            QuantizerPlan::Two(other) => {
                if self.bits.flag() {
                    (i32::from(other), true)
                } else {
                    (whole.size, false)
                }
            }
            QuantizerPlan::Free => match self.bits.read(3) {
                ESCAPE => (self.bits.read(5) as i32, false),
                difference => (whole.size + difference as i32, false),
            },
        };
        if size == 0 || size > COARSEST {
            return malformed("VC-1 quantizer of a macroblock");
        }
        Ok(Quantizer {
            size,
            has_half_step: whole.has_half_step && !is_other && size == whole.size,
            ..whole
        })
    }

    /// Which group of transform tables counts.
    pub(super) const fn transform_group(&self) -> usize {
        match self.picture.quantizer {
            ..5 => 0,
            5..13 => 1,
            _ => 2,
        }
    }

    /// Transform of the first coded inter block unless the picture has one for all.
    pub(super) fn macroblock_transform(&mut self) -> Parsed<Option<TransformChoice>> {
        if self.picture.transform.is_some() {
            return Ok(None);
        }
        let choice = self.tables.macroblock_transforms[self.transform_group()].read(&mut self.bits);
        choice.map_or_else(|| malformed("VC-1 transform"), |choice| Ok(Some(choice)))
    }

    /// Bit for the AC prediction if one of the intra blocks has a neighbor for it.
    pub(super) fn ac_prediction(&mut self, intra: u8) -> bool {
        let has_neighbor = |block: usize| {
            let [left, _, top] = self.work.edges_around(self.place, block, self.first_row);
            left.is_intra() || top.is_intra()
        };
        // blocks of the macroblock itself count too
        let within = |block: usize| match block {
            1 | 2 => intra & 0b1 != 0,
            3 => intra & 0b110 != 0,
            _ => false,
        };
        let is_needed = (0..BLOCKS).any(|block| intra >> block & 1 != 0 && (within(block) || has_neighbor(block)));
        is_needed && self.bits.flag()
    }

    fn predicted(&mut self) -> Parsed<()> {
        let index = self.index();
        let has_four = self.picture.four_vectors.mark(&mut self.bits, index);
        let is_skipped = self.picture.skipped.mark(&mut self.bits, index);
        if has_four {
            self.predicted_with_four(is_skipped)
        } else {
            self.predicted_with_one(is_skipped)
        }
    }

    pub(super) fn difference(&mut self) -> Parsed<motion::Difference> {
        let picture = self.picture;
        let is_half = picture.motion_mode.is_half();
        read_difference(
            &mut self.bits,
            self.tables,
            picture.motion_table,
            is_half,
            picture.range,
        )
    }

    /// Predictor of a macroblock or a block, chosen from the neighbors if that is told.
    pub(super) fn predictor(&mut self, block: Option<usize>) -> Vector {
        let motion = &self.work.motion[FORWARD];
        let neighbors = match block {
            Some(block) => motion.around_block(self.place, block, self.first_row, self.tools.is_early),
            None => motion.around_macroblock(self.place, self.first_row),
        };
        let predicted = Bounds::new(self.place, block, self.work.size).keep_near(motion::predict(neighbors));
        motion::choose(&mut self.bits, predicted, neighbors)
    }

    fn predicted_with_one(&mut self, is_skipped: bool) -> Parsed<()> {
        let difference = if is_skipped {
            motion::Difference {
                vector: Some(Vector::ZERO),
                has_more: false,
            }
        } else {
            self.difference()?
        };
        let Some(vector) = difference.vector else {
            return self.intra_in_inter(difference.has_more);
        };
        let vector = self.predictor(None).wrapping_add(vector, self.picture.range.limits());
        self.work.motion[FORWARD].fill(self.place, Motion::new(vector));
        let index = self.index();
        self.work.macroblocks[index] = Macroblock::default();
        self.compensate_one([Some(vector), None]);
        if !difference.has_more {
            self.no_blocks();
            return Ok(());
        }
        let pattern = self.inter_pattern()?;
        let quantizer = self.quantizer()?;
        let transform = self.macroblock_transform()?;
        self.blocks(Residual {
            pattern,
            quantizer,
            predicts_ac: false,
            transform,
        })
    }

    pub(super) fn intra_in_inter(&mut self, has_pattern: bool) -> Parsed<()> {
        let mut info = Macroblock {
            intra: Macroblock::ALL_INTRA,
            ..Macroblock::default()
        };
        info.is_smoothed = !matches!(self.picture.smoothing, Smoothing::None);
        let index = self.index();
        self.work.macroblocks[index] = info;
        self.work
            .motion
            .iter_mut()
            .for_each(|motion| motion.fill(self.place, Motion::INTRA));
        if has_pattern {
            let predicts_ac = self.bits.flag();
            let pattern = self.inter_pattern()?;
            let quantizer = self.quantizer()?;
            self.blocks(Residual {
                pattern,
                quantizer,
                predicts_ac,
                transform: None,
            })
        } else {
            let quantizer = self.quantizer()?;
            let predicts_ac = self.bits.flag();
            self.blocks(Residual {
                pattern: 0,
                quantizer,
                predicts_ac,
                transform: None,
            })
        }
    }

    fn predicted_with_four(&mut self, is_skipped: bool) -> Parsed<()> {
        let mut pattern = if is_skipped { 0 } else { self.inter_pattern()? };
        let mut intra = 0;
        for block in 0..LUMA_BLOCKS {
            let bit = 1 << (BLOCKS - 1 - block);
            let mut difference = Some(Vector::ZERO);
            if pattern & bit != 0 {
                let read = self.difference()?;
                difference = read.vector;
                if !read.has_more {
                    pattern ^= bit;
                }
            }
            let motion = if let Some(difference) = difference {
                Motion::new(
                    self.predictor(Some(block))
                        .wrapping_add(difference, self.picture.range.limits()),
                )
            } else {
                intra |= 1 << block;
                Motion::INTRA
            };
            self.work.motion[FORWARD].set(self.place, block, motion);
        }
        self.compensate_four(&mut intra);
        let index = self.index();
        let is_smoothed = !matches!(self.picture.smoothing, Smoothing::None);
        self.work.macroblocks[index] = Macroblock {
            intra,
            is_smoothed,
            shape: Shape::Four,
            ..self.work.macroblocks[index]
        };
        if intra == 0 && pattern == 0 {
            self.no_blocks();
            return Ok(());
        }
        let quantizer = self.quantizer()?;
        let predicts_ac = intra != 0 && self.ac_prediction(intra);
        let has_inter = (0..BLOCKS).any(|block| intra >> block & 1 == 0 && pattern >> (BLOCKS - 1 - block) & 1 != 0);
        let transform = if has_inter { self.macroblock_transform()? } else { None };
        self.blocks(Residual {
            pattern,
            quantizer,
            predicts_ac,
            transform,
        })
    }
}
