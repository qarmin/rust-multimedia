//! Headers of pictures: section 7.1.1 of the standard for progressive ones and 9.1.1 for interlaced ones.

use super::{
    bitplane::Bitplane,
    frame::{Coding, FrameHeader, Kind, read_ones, read_zeros},
    header::{Parsed, Profile, QuantizerChanges, QuantizerChoice, Refusal, Sequence, Tools, malformed, unsupported},
    tables::Tables,
    transform::Transform,
};
use crate::decoders::common::blocks::bits::BitReader;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum MotionMode {
    #[default]
    Quarter,
    /// Some macroblocks have a vector for each block.
    Mixed,
    Half,
    HalfBilinear,
}

impl MotionMode {
    pub(super) const fn is_half(self) -> bool {
        matches!(self, Self::Half | Self::HalfBilinear)
    }
}

/// Changes brightness and contrast of a reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Intensity {
    pub(super) scale: i32,
    pub(super) shift: i32,
}

/// Which macroblocks have a quantizer of their own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum QuantizerPlan {
    #[default]
    Constant,
    /// Another quantizer at the edges of the picture.
    Edges {
        left: bool,
        top: bool,
        right: bool,
        bottom: bool,
        quantizer: u8,
    },
    /// Each macroblock chooses between two.
    Two(u8),
    /// Each macroblock tells its own.
    Free,
}

/// How far vectors reach, as exponents of two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct MotionRange {
    /// Bits of the longest horizontal and vertical difference.
    pub(super) bits: (u32, u32),
}

impl MotionRange {
    const ALL: [Self; 4] = [
        Self { bits: (9, 8) },
        Self { bits: (10, 9) },
        Self { bits: (12, 10) },
        Self { bits: (13, 11) },
    ];

    /// Vectors are from minus this up to one less.
    pub(super) const fn limits(self) -> (i32, i32) {
        (1 << (self.bits.0 - 1), 1 << (self.bits.1 - 1))
    }
}

/// Fields that a predicted field refers to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum FieldReferences {
    #[default]
    Both,
    Nearest,
    Second,
}

/// Which macroblocks smooth the edges between intra blocks.
#[derive(Debug, Clone, Default)]
pub(super) enum Smoothing {
    #[default]
    None,
    All,
    Marked(Bitplane),
}

/// Settings of a progressive picture, an interlaced frame or one field.
#[derive(Debug, Clone)]
pub(super) struct Picture {
    pub(super) kind: Kind,
    pub(super) coding: Coding,
    pub(super) quantizer: i32,
    /// The quantizer is half a step larger where it is that of the picture.
    pub(super) has_half_step: bool,
    pub(super) is_uniform: bool,
    pub(super) motion_mode: MotionMode,
    /// Of the top and the bottom field; both the same for frames.
    pub(super) intensities: [Option<Intensity>; 2],
    pub(super) range: MotionRange,
    /// Longer differences in each direction, in interlaced pictures.
    pub(super) extended_differences: (bool, bool),
    pub(super) field_references: FieldReferences,
    pub(super) four_vectors: Bitplane,
    pub(super) skipped: Bitplane,
    pub(super) direct: Bitplane,
    pub(super) forward: Bitplane,
    pub(super) field_transforms: Bitplane,
    pub(super) ac_prediction: Bitplane,
    pub(super) smoothing: Smoothing,
    pub(super) quantizer_plan: QuantizerPlan,
    /// Of all blocks; `None` leaves it to the macroblocks.
    pub(super) transform: Option<Transform>,
    /// Which code tables are in use.
    pub(super) motion_table: usize,
    pub(super) pattern_table: usize,
    pub(super) mode_table: usize,
    pub(super) two_vector_table: usize,
    pub(super) four_vector_table: usize,
    pub(super) allows_four_vectors: bool,
    /// Coefficients of intra luma blocks and of all others.
    pub(super) coefficient_tables: [usize; 2],
    pub(super) dc_table: usize,
}

/// Up to it the quantizer has half steps and other tables count.
const LAST_FINE_QUANTIZER: u32 = 8;
/// From it on the edges of all intra blocks are smoothed.
const FIRST_SMOOTHED_QUANTIZER: i32 = 9;
/// Up to it the shortest code stands for vectors in quarter samples.
const LAST_SHARP_QUANTIZER: i32 = 12;
const COARSEST_QUANTIZER: i32 = 31;
/// Sizes for the implicit quantizer of the indices above the fine ones.
const IMPLICIT_QUANTIZERS: [i32; 23] = [
    6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 27, 29, 31,
];
/// Difference that stands for a quantizer sent as it is.
const QUANTIZER_ESCAPE: u32 = 7;
/// What the header of a picture is read with.
pub(super) struct PictureReader<'a, 'b> {
    pub(super) bits: &'a mut BitReader<'b>,
    pub(super) tables: &'a Tables,
    pub(super) sequence: &'a Sequence,
    pub(super) tools: &'a Tools,
    /// Macroblocks of the picture or field.
    pub(super) size: (usize, usize),
}

impl PictureReader<'_, '_> {
    /// Reads the settings of a frame, or of one of its fields, and completes the header of the frame.
    pub(super) fn read(&mut self, frame: &mut FrameHeader, kind: Kind) -> Parsed<Picture> {
        let is_advanced = self.sequence.profile == Profile::Advanced;
        if !is_advanced && kind.is_intra() {
            self.bits.skip(7); // fullness of the buffer
        }
        let index = self.bits.read(5);
        if index == 0 {
            return malformed("VC-1 quantizer");
        }
        let has_half_step = index <= LAST_FINE_QUANTIZER && self.bits.flag();
        let is_uniform = match self.tools.quantizer {
            QuantizerChoice::Implicit => index <= LAST_FINE_QUANTIZER,
            QuantizerChoice::PerPicture => self.bits.flag(),
            QuantizerChoice::AlwaysNonUniform => false,
            QuantizerChoice::AlwaysUniform => true,
        };
        let coarse = index.checked_sub(LAST_FINE_QUANTIZER + 1);
        let quantizer = match (self.tools.quantizer, coarse) {
            (QuantizerChoice::Implicit, Some(coarse)) => IMPLICIT_QUANTIZERS[coarse as usize],
            _ => index as i32,
        };
        if is_advanced && self.sequence.presentation.postprocessing {
            self.bits.skip(2);
        }
        let mut picture = Picture {
            kind,
            coding: frame.coding,
            quantizer,
            has_half_step,
            is_uniform,
            motion_mode: MotionMode::default(),
            intensities: [None, None],
            range: MotionRange::ALL[0],
            extended_differences: (false, false),
            field_references: FieldReferences::default(),
            four_vectors: Bitplane::Empty,
            skipped: Bitplane::Empty,
            direct: Bitplane::Empty,
            forward: Bitplane::Empty,
            field_transforms: Bitplane::Empty,
            ac_prediction: Bitplane::InMacroblocks,
            smoothing: Smoothing::None,
            quantizer_plan: QuantizerPlan::Constant,
            transform: Some(Transform::Whole),
            motion_table: 0,
            pattern_table: 0,
            mode_table: 0,
            two_vector_table: 0,
            four_vector_table: 0,
            allows_four_vectors: false,
            coefficient_tables: [0, 0],
            dc_table: 0,
        };
        if kind.is_intra() {
            self.intra(&mut picture)?;
        } else {
            match frame.coding {
                Coding::Progressive => self.progressive(&mut picture)?,
                Coding::InterlacedFrame => self.interlaced_frame(&mut picture, frame)?,
                Coding::Fields => self.field(&mut picture)?,
            }
            if kind == Kind::Predicted && self.tools.overlap && quantizer >= FIRST_SMOOTHED_QUANTIZER {
                picture.smoothing = Smoothing::All;
            }
            self.changing_quantizer(&mut picture)?;
            picture.transform = self.transform();
        }
        self.coefficients(&mut picture, index);
        if is_advanced && kind.is_intra() {
            self.changing_quantizer(&mut picture)?;
        }
        if self.bits.is_overread() {
            return malformed("VC-1 picture header");
        }
        Ok(picture)
    }

    fn bitplane(&mut self) -> Parsed<Bitplane> {
        Bitplane::read(self.bits, self.tables, self.size).ok_or(Refusal::Malformed("VC-1 bitplane"))
    }

    fn intra(&mut self, picture: &mut Picture) -> Parsed<()> {
        let is_smoothed = self.tools.overlap && picture.quantizer >= FIRST_SMOOTHED_QUANTIZER;
        if is_smoothed {
            picture.smoothing = Smoothing::All;
        }
        if self.sequence.profile != Profile::Advanced {
            self.motion_range();
            return if picture.kind == Kind::Intra {
                self.resolution()
            } else {
                Ok(())
            };
        }
        if picture.coding == Coding::InterlacedFrame {
            picture.field_transforms = self.bitplane()?;
        }
        picture.ac_prediction = self.bitplane()?;
        if self.tools.overlap && !is_smoothed && self.bits.flag() {
            picture.smoothing = if self.bits.flag() {
                Smoothing::Marked(self.bitplane()?)
            } else {
                Smoothing::All
            };
        }
        Ok(())
    }

    fn resolution(&mut self) -> Parsed<()> {
        if self.tools.multiple_resolutions && self.bits.read(2) != 0 {
            return unsupported("VC-1 pictures of reduced size");
        }
        Ok(())
    }

    fn motion_range(&mut self) -> MotionRange {
        let index = if self.tools.extended_motion {
            read_ones(self.bits, 3)
        } else {
            0
        };
        MotionRange::ALL[index as usize]
    }

    fn extended_differences(&mut self) -> (bool, bool) {
        let index = if self.tools.extended_differences {
            read_ones(self.bits, 3)
        } else {
            0
        };
        (index & 1 != 0, index & 2 != 0)
    }

    fn intensity(&mut self) -> Intensity {
        Intensity {
            scale: self.bits.read(6) as i32,
            shift: self.bits.read(6) as i32,
        }
    }

    /// `None` stands for a change of the brightness, after which the mode follows.
    fn motion_mode(&mut self, quantizer: i32, has_intensity: bool) -> Option<MotionMode> {
        let by_code = if quantizer > LAST_SHARP_QUANTIZER {
            [
                MotionMode::HalfBilinear,
                MotionMode::Quarter,
                MotionMode::Half,
                MotionMode::Mixed,
            ]
        } else {
            [
                MotionMode::Quarter,
                MotionMode::Mixed,
                MotionMode::Half,
                MotionMode::HalfBilinear,
            ]
        };
        let zeros = read_zeros(self.bits, 3) as usize;
        if zeros == 3 && has_intensity && self.bits.flag() {
            return None;
        }
        Some(by_code[zeros])
    }

    fn progressive(&mut self, picture: &mut Picture) -> Parsed<()> {
        picture.range = self.motion_range();
        if picture.kind == Kind::Bidirectional {
            picture.motion_mode = if self.bits.flag() {
                MotionMode::Quarter
            } else {
                MotionMode::HalfBilinear
            };
            picture.direct = self.bitplane()?;
        } else {
            self.resolution()?;
            picture.motion_mode = if let Some(mode) = self.motion_mode(picture.quantizer, true) {
                mode
            } else {
                let mode = self.motion_mode(picture.quantizer, false).unwrap_or_default();
                picture.intensities = [Some(self.intensity()); 2];
                mode
            };
            if picture.motion_mode == MotionMode::Mixed {
                picture.four_vectors = self.bitplane()?;
            }
        }
        picture.skipped = self.bitplane()?;
        picture.motion_table = self.bits.read(2) as usize;
        picture.pattern_table = self.bits.read(2) as usize;
        Ok(())
    }

    fn interlaced_frame(&mut self, picture: &mut Picture, frame: &mut FrameHeader) -> Parsed<()> {
        let is_bidirectional = picture.kind == Kind::Bidirectional;
        if is_bidirectional {
            frame.read_fraction(self.bits)?;
        }
        picture.range = self.motion_range();
        picture.extended_differences = self.extended_differences();
        picture.allows_four_vectors = !is_bidirectional && self.bits.flag();
        if self.bits.flag() {
            if is_bidirectional {
                return malformed("brightness of a bidirectional VC-1 picture");
            }
            picture.intensities = [Some(self.intensity()); 2];
        }
        if is_bidirectional {
            picture.direct = self.bitplane()?;
        }
        picture.skipped = self.bitplane()?;
        picture.mode_table = self.bits.read(2) as usize;
        picture.motion_table = self.bits.read(2) as usize;
        picture.pattern_table = self.bits.read(3) as usize;
        picture.two_vector_table = self.bits.read(2) as usize;
        if is_bidirectional || picture.allows_four_vectors {
            picture.four_vector_table = self.bits.read(2) as usize;
        }
        Ok(())
    }

    fn field(&mut self, picture: &mut Picture) -> Parsed<()> {
        let is_bidirectional = picture.kind == Kind::Bidirectional;
        if !is_bidirectional && !self.bits.flag() {
            picture.field_references = if self.bits.flag() {
                FieldReferences::Second
            } else {
                FieldReferences::Nearest
            };
        }
        picture.range = self.motion_range();
        picture.extended_differences = self.extended_differences();
        picture.motion_mode = if let Some(mode) = self.motion_mode(picture.quantizer, !is_bidirectional) {
            mode
        } else {
            let mode = self.motion_mode(picture.quantizer, false).unwrap_or_default();
            let for_both = self.bits.flag();
            let only_bottom = !for_both && self.bits.flag();
            let top = (!only_bottom).then(|| self.intensity());
            picture.intensities = [top, (for_both || only_bottom).then(|| self.intensity())];
            mode
        };
        if is_bidirectional {
            picture.forward = self.bitplane()?;
        }
        picture.allows_four_vectors = picture.motion_mode == MotionMode::Mixed;
        picture.mode_table = self.bits.read(3) as usize;
        let has_two_references = picture.field_references == FieldReferences::Both;
        picture.motion_table = self.bits.read(if has_two_references { 3 } else { 2 }) as usize;
        picture.pattern_table = self.bits.read(3) as usize;
        if picture.allows_four_vectors {
            picture.four_vector_table = self.bits.read(2) as usize;
        }
        Ok(())
    }

    fn transform(&mut self) -> Option<Transform> {
        if !self.tools.variable_transform {
            return Some(Transform::Whole);
        }
        self.bits.flag().then(|| {
            [
                Transform::Whole,
                Transform::Rows,
                Transform::Columns,
                Transform::Quarters,
            ][self.bits.read(2) as usize]
        })
    }

    fn coefficients(&mut self, picture: &mut Picture, quantizer_index: u32) {
        const INTRA_TABLES: usize = 0;
        const OTHER_TABLES: usize = 4;
        let table = |index: u32| {
            if index == 0 && quantizer_index > LAST_FINE_QUANTIZER {
                3
            } else {
                index as usize
            }
        };
        let chroma = table(read_ones(self.bits, 2));
        let luma = if picture.kind.is_intra() {
            table(read_ones(self.bits, 2))
        } else {
            chroma
        };
        picture.coefficient_tables = [INTRA_TABLES + luma, OTHER_TABLES + chroma];
        picture.dc_table = usize::from(self.bits.flag());
    }

    fn other_quantizer(&mut self, picture: &Picture) -> Parsed<u8> {
        let difference = self.bits.read(3);
        let quantizer = if difference == QUANTIZER_ESCAPE {
            self.bits.read(5) as i32
        } else {
            picture.quantizer + difference as i32 + 1
        };
        if quantizer == 0 || quantizer > COARSEST_QUANTIZER {
            return malformed("VC-1 quantizer");
        }
        Ok(quantizer as u8)
    }

    fn changing_quantizer(&mut self, picture: &mut Picture) -> Parsed<()> {
        const ALL_EDGES: [bool; 4] = [true; 4];
        let edges = match self.tools.quantizer_changes {
            QuantizerChanges::None => return Ok(()),
            QuantizerChanges::AlwaysEdges => ALL_EDGES,
            QuantizerChanges::PerPicture => {
                if !self.bits.flag() {
                    return Ok(());
                }
                match self.bits.read(2) {
                    0 => ALL_EDGES,
                    1 => {
                        let first = self.bits.read(2);
                        std::array::from_fn(|edge| edge as u32 == first || edge as u32 == (first + 1) % 4)
                    }
                    2 => {
                        let only = self.bits.read(2);
                        std::array::from_fn(|edge| edge as u32 == only)
                    }
                    _ => {
                        picture.quantizer_plan = if self.bits.flag() {
                            QuantizerPlan::Two(self.other_quantizer(picture)?)
                        } else {
                            QuantizerPlan::Free
                        };
                        return Ok(());
                    }
                }
            }
        };
        let [left, top, right, bottom] = edges;
        let quantizer = self.other_quantizer(picture)?;
        picture.quantizer_plan = QuantizerPlan::Edges {
            left,
            top,
            right,
            bottom,
            quantizer,
        };
        Ok(())
    }
}
