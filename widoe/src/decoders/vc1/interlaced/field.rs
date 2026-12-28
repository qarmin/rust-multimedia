//! Macroblocks of single fields: sections 10.3 and 10.4 of the standard.

use super::{
    super::{
        compensation::{Filter, Request, Target, View, chroma_vector, predict as compensate},
        frame::Kind,
        header::{Parsed, malformed},
        macroblock::{BACKWARD, FORWARD, Prediction, Residual, SliceDecoder},
        motion::{Motion, Vector, combine, median_of_vectors, wrap},
        picture::{FieldReferences, Smoothing},
        workspace::{LUMA_BLOCKS, Macroblock, Shape},
    },
    scaling::Scaling,
    vectors::Differences,
};
use crate::decoders::common::blocks::bits::BitReader;

pub(super) const SAME: usize = 0;
pub(super) const OPPOSITE: usize = 1;

/// Where a field stands and what it refers to.
#[derive(Clone, Copy)]
pub(crate) struct Fields<'a> {
    /// In the past and the future: the field of the same parity and the other one.
    pub(super) views: [[Option<View<'a>>; 2]; 2],
    pub(super) is_bottom: bool,
    pub(super) scaling: [Scaling; 2],
    /// Motion of the field of the same parity in the future.
    pub(super) co_located: &'a [Motion],
}

/// Type of a macroblock and what is sent for it.
#[derive(Clone, Copy)]
enum Mode {
    Intra { has_pattern: bool },
    One { has_difference: bool, has_pattern: bool },
    Four { has_pattern: bool },
}

impl Mode {
    const fn from_index(index: u8) -> Self {
        let is_odd = index & 1 != 0;
        match index {
            0 | 1 => Self::Intra { has_pattern: is_odd },
            2..=5 => Self::One {
                has_difference: is_odd,
                has_pattern: index >= 4,
            },
            _ => Self::Four { has_pattern: is_odd },
        }
    }
}

/// Predictors into the field of the same parity and into the other one.
struct Predictors {
    chosen: [Vector; 2],
    /// Above and left; `None` unless both are there.
    sides: Option<[[Vector; 2]; 2]>,
    dominant: usize,
}

fn center(candidates: [Option<Vector>; 3]) -> Vector {
    match candidates {
        [Some(only), None, None] | [None, Some(only), None] | [None, None, Some(only)] => only,
        _ => median_of_vectors(candidates.map(Option::unwrap_or_default)),
    }
}

fn choose(bits: &mut BitReader<'_>, predicted: Vector, [above, left]: [Vector; 2], threshold: i32) -> Vector {
    if predicted.distance(above) <= threshold && predicted.distance(left) <= threshold {
        return predicted;
    }
    if bits.flag() { above } else { left }
}

impl<'a> SliceDecoder<'a> {
    pub(crate) fn field(&mut self) -> Parsed<()> {
        let Some(fields) = self.references.fields else {
            return malformed("VC-1 field without its reference");
        };
        let tables = &self.tables.interlaced;
        let modes = if self.picture.allows_four_vectors {
            &tables.mixed_field_modes
        } else {
            &tables.field_modes
        };
        let Some(mode) = modes[self.picture.mode_table].read(&mut self.bits) else {
            return malformed("mode of a VC-1 macroblock");
        };
        match Mode::from_index(mode) {
            Mode::Intra { has_pattern } => self.intra_in_field(has_pattern),
            Mode::One {
                has_difference,
                has_pattern,
            } => self.field_with_one(fields, has_difference, has_pattern),
            Mode::Four { has_pattern } => self.field_with_four(fields, has_pattern),
        }
    }

    fn intra_in_field(&mut self, has_pattern: bool) -> Parsed<()> {
        self.begin_intra(false);
        let quantizer = self.quantizer()?;
        let predicts_ac = self.bits.flag();
        let pattern = if has_pattern { self.interlaced_pattern()? } else { 0 };
        self.blocks(Residual {
            pattern,
            quantizer,
            predicts_ac,
            transform: None,
        })
    }

    /// Notes that a macroblock between others is intra.
    pub(super) fn begin_intra(&mut self, has_field_transform: bool) {
        let index = self.index();
        self.work.macroblocks[index] = Macroblock {
            intra: Macroblock::ALL_INTRA,
            has_field_transform,
            is_smoothed: !matches!(self.picture.smoothing, Smoothing::None),
            ..Macroblock::default()
        };
        for motion in &mut self.work.motion {
            motion.fill(self.place, Motion::INTRA);
        }
    }

    pub(super) fn interlaced_pattern(&mut self) -> Parsed<u8> {
        // the first code is for the pattern 1
        let table = &self.tables.interlaced.patterns[self.picture.pattern_table];
        self.pattern_from(table).map(|index| index + 1)
    }

    /// What follows the vectors of an inter macroblock.
    pub(super) fn residual(&mut self, pattern: u8) -> Parsed<()> {
        let quantizer = self.quantizer()?;
        let transform = self.macroblock_transform()?;
        self.blocks(Residual {
            pattern,
            quantizer,
            predicts_ac: false,
            transform,
        })
    }

    fn field_with_one(&mut self, fields: &Fields<'a>, has_difference: bool, has_pattern: bool) -> Parsed<()> {
        let is_bidirectional = self.picture.kind == Kind::Bidirectional;
        let index = self.index();
        self.work.macroblocks[index] = Macroblock::default();
        let motion = if !is_bidirectional || self.picture.forward.mark(&mut self.bits, index) {
            let motion = self.field_motion(fields, FORWARD, None, has_difference)?;
            self.keep_motion(fields, FORWARD, motion);
            [Some(motion), None]
        } else if !self.bits.flag() {
            let motion = self.field_motion(fields, BACKWARD, None, has_difference)?;
            self.keep_motion(fields, BACKWARD, motion);
            [None, Some(motion)]
        } else {
            let motion = if self.bits.flag() {
                let has_second = self.bits.flag();
                let forward = self.field_motion(fields, FORWARD, None, has_difference)?;
                [forward, self.field_motion(fields, BACKWARD, None, has_second)?]
            } else {
                self.direct_field_motion(fields)
            };
            for (field, motion) in self.work.motion.iter_mut().zip(motion) {
                field.fill(self.place, motion);
            }
            motion.map(Some)
        };
        let pattern = if has_pattern { self.interlaced_pattern()? } else { 0 };
        self.compensate_field(fields, motion);
        if has_pattern {
            self.residual(pattern)
        } else {
            self.no_blocks();
            Ok(())
        }
    }

    fn field_with_four(&mut self, fields: &Fields<'a>, has_pattern: bool) -> Parsed<()> {
        let index = self.index();
        let is_forward = self.picture.kind != Kind::Bidirectional || self.picture.forward.mark(&mut self.bits, index);
        let direction = if is_forward { FORWARD } else { BACKWARD };
        let table = &self.tables.interlaced.four_vectors[self.picture.four_vector_table];
        let Some(sent) = table.read(&mut self.bits) else {
            return malformed("VC-1 pattern of motion vectors");
        };
        self.work.macroblocks[index] = Macroblock {
            shape: Shape::Four,
            ..Macroblock::default()
        };
        for block in 0..LUMA_BLOCKS {
            let has_difference = sent >> (LUMA_BLOCKS - 1 - block) & 1 != 0;
            let motion = self.field_motion(fields, direction, Some(block), has_difference)?;
            self.work.motion[direction].set(self.place, block, motion);
        }
        if self.picture.kind == Kind::Bidirectional {
            let other = FORWARD + BACKWARD - direction;
            let motion = self.dominant_motion(fields, other);
            self.work.motion[other].fill(self.place, motion);
        }
        let pattern = if has_pattern { self.interlaced_pattern()? } else { 0 };
        self.compensate_field_blocks(fields, direction);
        if has_pattern {
            self.residual(pattern)
        } else {
            self.no_blocks();
            Ok(())
        }
    }

    /// Stores a vector; the other direction of a bidirectional picture gets its prediction.
    fn keep_motion(&mut self, fields: &Fields<'a>, direction: usize, motion: Motion) {
        self.work.motion[direction].fill(self.place, motion);
        if self.picture.kind == Kind::Bidirectional {
            let other = FORWARD + BACKWARD - direction;
            let motion = self.dominant_motion(fields, other);
            self.work.motion[other].fill(self.place, motion);
        }
    }

    fn dominant_motion(&self, fields: &Fields<'a>, direction: usize) -> Motion {
        let predictors = self.field_predictors(fields, direction, None);
        Motion {
            vector: predictors.chosen[predictors.dominant],
            is_opposite: predictors.dominant == OPPOSITE,
            is_intra: false,
        }
    }

    fn field_predictors(&self, fields: &Fields<'a>, direction: usize, block: Option<usize>) -> Predictors {
        let motion = &self.work.motion[direction];
        let neighbors = match block {
            Some(block) => motion.around_block(self.place, block, self.first_row, false),
            None => motion.around_field_macroblock(self.place, self.first_row),
        };
        let mut candidates = neighbors.map(|motion| motion.filter(|motion| !motion.is_intra));
        if neighbors[0].is_none() {
            candidates[1] = None;
        }
        let limits = self.picture.range.limits();
        let convert = |motion: Motion, reference: usize| {
            if motion.is_opposite == (reference == OPPOSITE) || self.picture.field_references != FieldReferences::Both {
                return motion.vector;
            }
            let is_opposite = reference == OPPOSITE;
            let is_bottom_to_top = fields.is_bottom && is_opposite;
            fields.scaling[direction].convert(motion.vector, is_opposite, limits, is_bottom_to_top)
        };
        let converted = [SAME, OPPOSITE].map(|to| candidates.map(|motion| motion.map(|motion| convert(motion, to))));
        let opposite = candidates.iter().flatten().filter(|motion| motion.is_opposite).count();
        let same = candidates.iter().flatten().count() - opposite;
        let sides = converted.map(|[above, _, left]| Some([above?, left?]));
        Predictors {
            chosen: converted.map(center),
            sides: match sides {
                [Some(same), Some(opposite)] => Some([same, opposite]),
                _ => None,
            },
            dominant: match self.picture.field_references {
                FieldReferences::Both => usize::from(same <= opposite),
                FieldReferences::Nearest => OPPOSITE,
                FieldReferences::Second => SAME,
            },
        }
    }

    fn field_motion(
        &mut self,
        fields: &Fields<'a>,
        direction: usize,
        block: Option<usize>,
        has_difference: bool,
    ) -> Parsed<Motion> {
        const FAR: i32 = 32;
        let picture = self.picture;
        let has_both = picture.field_references == FieldReferences::Both;
        let tables = &self.tables.interlaced;
        let differences = Differences {
            table: if has_both {
                &tables.two_field_motion[picture.motion_table]
            } else {
                &tables.one_field_motion[picture.motion_table]
            },
            range: picture.range,
            is_extended: picture.extended_differences,
        };
        let (difference, is_other) = match (has_difference, has_both) {
            (false, _) => (Vector::ZERO, false),
            (true, true) => differences.read_with_field(&mut self.bits)?,
            (true, false) => (differences.read_plain(&mut self.bits)?, false),
        };
        let predictors = self.field_predictors(fields, direction, block);
        let reference = predictors.dominant ^ usize::from(is_other);
        let mut predicted = predictors.chosen[reference];
        if let Some(sides) = predictors.sides.filter(|_| picture.kind == Kind::Predicted) {
            let threshold = if picture.motion_mode.is_half() { FAR / 2 } else { FAR };
            predicted = choose(&mut self.bits, predicted, sides[reference], threshold);
        }
        let (limit_x, limit_y) = picture.range.limits();
        let limit_y = if has_both { limit_y / 2 } else { limit_y };
        let shift = i32::from(fields.is_bottom && reference == OPPOSITE);
        Ok(Motion {
            vector: Vector::new(
                wrap(predicted.x + difference.x, limit_x),
                wrap(predicted.y + difference.y - shift, limit_y) + shift,
            ),
            is_opposite: reference == OPPOSITE,
            is_intra: false,
        })
    }

    /// Vectors that follow from the field in the future.
    fn direct_field_motion(&self, fields: &Fields<'a>) -> [Motion; 2] {
        let (x, y) = self.place;
        let width = 2 * self.work.size.0;
        let blocks: [Option<Motion>; 4] = std::array::from_fn(|block| {
            fields
                .co_located
                .get((2 * y + block / 2) * width + 2 * x + block % 2)
                .copied()
        });
        let blocks = blocks.map(|motion| motion.filter(|motion| !motion.is_intra).unwrap_or_default());
        let (vector, is_opposite) = if blocks.iter().all(|block| *block == blocks[0]) {
            (blocks[0].vector, blocks[0].is_opposite)
        } else {
            representative(&blocks)
        };
        let scale = self.header.fraction.scale();
        let is_half = self.picture.motion_mode.is_half();
        [scale, scale - 256].map(|scale| Motion {
            // the vectors in store are in quarter samples
            vector: vector.map(|value| {
                if is_half {
                    (value * scale + 255) >> 9
                } else {
                    (value * scale + 128) >> 8
                }
            }),
            is_opposite,
            is_intra: false,
        })
    }

    /// In quarter samples, as the picture may count in halves.
    fn in_quarters(&self, vector: Vector) -> Vector {
        if self.picture.motion_mode.is_half() {
            vector.map(|value| value * 2)
        } else {
            vector
        }
    }

    fn compensate_field(&mut self, fields: &Fields<'a>, motion: [Option<Motion>; 2]) {
        if !self.has_samples() {
            return;
        }
        let mut prediction = Prediction {
            luma: [0; 256],
            chroma: [[0; 64]; 2],
        };
        let mut averages = false;
        for (motion, views) in motion.into_iter().zip(fields.views) {
            let Some(motion) = motion else {
                continue;
            };
            let vector = self.in_quarters(motion.vector);
            if let Some(view) = views[usize::from(motion.is_opposite)] {
                let position = self
                    .origin()
                    .zip(vector, |a, b| a + b)
                    .zip(fields.shift(motion.is_opposite), |a, b| a + b);
                let request = Request {
                    plane: 0,
                    position,
                    size: (16, 16),
                    filter: self.filter(),
                    rounds_down: self.rounds_down,
                };
                let mut target = Target {
                    samples: &mut prediction.luma,
                    stride: 16,
                    averages,
                };
                compensate(&view, request, &mut target);
            }
            self.compensate_field_chroma(fields, views, (vector, motion.is_opposite), averages, &mut prediction);
            averages = true;
        }
        self.put(&prediction);
    }

    fn compensate_field_chroma(
        &mut self,
        fields: &Fields<'a>,
        views: [Option<View<'a>>; 2],
        (vector, is_opposite): (Vector, bool),
        averages: bool,
        prediction: &mut Prediction,
    ) {
        let vector = chroma_vector(vector, self.tools.fast_chroma);
        let index = self.index();
        let info = &mut self.work.macroblocks[index];
        info.chroma_vector = vector;
        info.is_chroma_opposite = is_opposite;
        let Some(view) = views[usize::from(is_opposite)] else {
            return;
        };
        let origin = self.origin().map(|value| value / 2);
        let position = origin
            .zip(vector, |a, b| a + b)
            .zip(fields.shift(is_opposite), |a, b| a + b);
        for (plane, samples) in (1..).zip(&mut prediction.chroma) {
            let request = Request {
                plane,
                position,
                size: (8, 8),
                filter: Filter::Bilinear,
                rounds_down: self.rounds_down,
            };
            let mut target = Target {
                samples,
                stride: 8,
                averages,
            };
            compensate(&view, request, &mut target);
        }
    }

    fn compensate_field_blocks(&mut self, fields: &Fields<'a>, direction: usize) {
        if !self.has_samples() {
            return;
        }
        let mut prediction = Prediction {
            luma: [0; 256],
            chroma: [[0; 64]; 2],
        };
        let views = fields.views[direction];
        let mut blocks = self.work.motion[direction].of_macroblock(self.place);
        for (block, motion) in blocks.iter_mut().enumerate() {
            motion.vector = self.in_quarters(motion.vector);
            let Some(view) = views[usize::from(motion.is_opposite)] else {
                continue;
            };
            let inner = Vector::new((block % 2 * 32) as i32, (block / 2 * 32) as i32);
            let position = self
                .origin()
                .zip(inner, |a, b| a + b)
                .zip(motion.vector, |a, b| a + b)
                .zip(fields.shift(motion.is_opposite), |a, b| a + b);
            let request = Request {
                plane: 0,
                position,
                size: (8, 8),
                filter: self.filter(),
                rounds_down: self.rounds_down,
            };
            let mut target = Target {
                samples: &mut prediction.luma[block / 2 * 128 + block % 2 * 8..],
                stride: 16,
                averages: false,
            };
            compensate(&view, request, &mut target);
        }
        self.compensate_field_chroma(fields, views, representative(&blocks), false, &mut prediction);
        self.put(&prediction);
    }
}

/// One vector for four blocks, into the field that most of them refer to.
fn representative(blocks: &[Motion; 4]) -> (Vector, bool) {
    let is_opposite = blocks.iter().filter(|motion| motion.is_opposite).count() > blocks.len() / 2;
    let vectors: Vec<Vector> = blocks
        .iter()
        .filter(|motion| motion.is_opposite == is_opposite)
        .map(|motion| motion.vector)
        .collect();
    (combine(&vectors).unwrap_or_default(), is_opposite)
}

impl Fields<'_> {
    /// Lines of the other field lie between those of this one.
    const fn shift(&self, is_opposite: bool) -> Vector {
        const HALF_A_LINE: i32 = 2;
        match (is_opposite, self.is_bottom) {
            (false, _) => Vector::ZERO,
            (true, true) => Vector::new(0, HALF_A_LINE),
            (true, false) => Vector::new(0, -HALF_A_LINE),
        }
    }
}
