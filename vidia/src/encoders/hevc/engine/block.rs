//! One transform block: its coefficients, levels and reconstruction for a prediction.

use crate::{
    decoders::hevc::steps::{Extent, Precision, inverse_cosine, inverse_sine},
    encoders::hevc::engine::{
        frame::Frame,
        kernels,
        pixel::Pixel,
        rdoq::{self, Prices, Scale},
        residual::Shape,
        scan::Scan,
        transform::{forward_cosine, forward_sine},
    },
};

/// Factors that turn a coefficient into a level, in parts of 1 << 14. They are the inverses of those of the specification.
const QUANTIZER_FACTORS: [f32; 6] = [26214.0, 23302.0, 20560.0, 18396.0, 16384.0, 14564.0];
/// `levelScale`
const LEVEL_SCALES: [i32; 6] = [40, 45, 51, 57, 64, 72];
/// The scale at which a step is one sample.
const UNIT_SCALE: f32 = 64.0;
/// `m` of clause 8.6.4.2 without scaling lists
const FLAT: i32 = 16;

/// A prediction whose squared error is worth fewer bits than this gets no levels, which would hardly cost less.
const LEAST_BITS: f64 = 8.0;

#[derive(Clone, Copy, Debug)]
pub struct Block {
    pub plane: usize,
    /// In samples of the plane.
    pub x: usize,
    pub y: usize,
    pub log2_side: usize,
}

/// How a block is coded, besides its place.
#[derive(Clone, Copy, Debug)]
pub struct Coding {
    pub is_intra: bool,
    pub scan: Scan,
    /// Context of the flag that says that the block has levels.
    pub coded_context: usize,
}

/// A coded block in rows without gaps.
#[derive(Clone, Debug)]
pub struct Trial<S> {
    /// Empty when the block has none.
    pub levels: Vec<i16>,
    pub samples: Vec<S>,
    pub squared_error: f64,
    /// Of the levels and the flag for them.
    pub bits: f64,
}

impl<S> Trial<S> {
    pub fn is_coded(&self) -> bool {
        !self.levels.is_empty()
    }
}

/// Factors of a quantiser for blocks of one size. Levels and coefficients are the same for every depth: the finer quantisers of deep samples and the
/// larger shift behind the transform cancel out.
#[derive(Clone, Copy)]
struct Step {
    scale: Scale,
    factor: i32,
    shift: u32,
}

impl Step {
    fn new(qp: i32, log2_side: usize) -> Self {
        let (doubled, part) = (qp / 6, (qp % 6) as usize);
        let factor = LEVEL_SCALES[part] << doubled;
        let step = factor as f32 / UNIT_SCALE;
        Self {
            scale: Scale {
                exact: QUANTIZER_FACTORS[part] / (1_i64 << (21 + doubled - log2_side as i32)) as f32,
                energy: step * step,
            },
            factor: factor * FLAT,
            shift: log2_side as u32 + 3,
        }
    }
}

/// The part of a block that has levels.
fn extent(levels: &[i16], side: usize) -> Extent {
    let mut columns = [0_i16; 32];
    let mut rows = 0;
    for (y, row) in levels.chunks_exact(side).enumerate() {
        let mut any = 0;
        for (column, &level) in columns.iter_mut().zip(row) {
            *column |= level;
            any |= level;
        }
        if any != 0 {
            rows = y + 1;
        }
    }
    Extent {
        columns: columns
            .iter()
            .rposition(|&column| column != 0)
            .map_or(0, |last| last + 1),
        rows,
    }
}

impl<S: Pixel> Frame<'_, S> {
    /// Transforms, quantises and reconstructs a block for `prediction`, which has rows without gaps. Nothing is written to the picture.
    pub fn trial(&self, block: Block, prediction: &[S], coding: Coding) -> Trial<S> {
        match block.log2_side {
            2 => self.trial_of::<16>(block, prediction, coding),
            3 => self.trial_of::<64>(block, prediction, coding),
            4 => self.trial_of::<256>(block, prediction, coding),
            _ => self.trial_of::<1024>(block, prediction, coding),
        }
    }

    fn without_levels(&self, prediction: &[S], squared_error: f64, coding: Coding) -> Trial<S> {
        Trial {
            levels: Vec::new(),
            samples: prediction.to_vec(),
            squared_error,
            bits: self.rate_model().cost(coding.coded_context, false),
        }
    }

    fn trial_of<const AREA: usize>(&self, block: Block, prediction: &[S], coding: Coding) -> Trial<S> {
        let Block { plane, x, y, log2_side } = block;
        let (side, stride) = (1 << log2_side, self.stride(plane));
        let is_luma = plane == 0;
        let source = (&self.src[plane][y * stride + x..], stride);
        let prediction: &[S; AREA] = prediction.first_chunk().expect("a whole block");
        if !coding.is_intra {
            let error = f64::from(S::squared_error(source, (prediction, side), (side, side)));
            if error < self.lambda * LEAST_BITS {
                return self.without_levels(prediction, error, coding);
            }
        }
        let mut residual = [0; AREA];
        S::residual(source, (prediction, side), (side, side), &mut residual);
        let mut raw = [0; AREA];
        let sine = coding.is_intra && is_luma && log2_side == 2;
        if sine {
            forward_sine(residual.first_chunk().expect("a block of 4x4"), S::DEPTH, &mut raw);
        } else {
            forward_cosine(&residual, log2_side, S::DEPTH, &mut raw);
        }
        let step = Step::new(self.block_qp(plane), log2_side);
        let rate = self.rate.as_ref().expect("rate model exists while analysing");
        let shape = Shape {
            log2_side,
            is_luma,
            scan: coding.scan,
        };
        let mut levels = [0; AREA];
        let prices = Prices {
            rate,
            lambda: (self.lambda / S::ERROR_SCALE) as f32,
            coded: coding.coded_context,
        };
        let room = &mut self.room.borrow_mut();
        let bits = rdoq::choose_levels(&raw, shape, step.scale, &prices, room, &mut levels);
        let Some(bits) = bits else {
            let error = f64::from(S::squared_error(source, (prediction, side), (side, side)));
            return self.without_levels(prediction, error, coding);
        };
        kernels::scale(&levels, step.factor, step.shift, &mut residual);
        let precision = Precision {
            depth: S::DEPTH,
            is_extended: false,
        };
        if sine {
            inverse_sine(&mut residual, precision);
        } else {
            inverse_cosine(&mut residual, log2_side, extent(&levels, side), precision);
        }
        let mut samples = [S::default(); AREA];
        S::add(prediction, &residual, &mut samples);
        Trial {
            levels: levels.to_vec(),
            squared_error: f64::from(S::squared_error(source, (&samples, side), (side, side))),
            samples: samples.to_vec(),
            bits: f64::from(bits),
        }
    }
}
