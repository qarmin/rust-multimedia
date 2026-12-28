//! Ways to code an inter block: their cost with a residual, and the one that is taken.

use std::rc::Rc;

use crate::encoders::hevc::engine::{
    block::{Block, Coding, Trial},
    cabac::context,
    frame::{CTB_LOG2, CuData, Frame, InterInfo, PartMode, PuInfo, TuData},
    inter::{Motion, Mv, Pu},
    intra,
    intra_unit::CHROMA_DERIVED,
    pixel::Pixel,
    prediction::Prediction,
    scan::Scan,
    syntax::LARGEST_TRANSFORM_LOG2,
};

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Skip(usize),
    Merge(usize),
    Coded { predictor: [usize; 2], difference: [Mv; 2] },
}

/// The motion of a prediction block and how it is written.
#[derive(Clone, Copy, Debug)]
pub struct Choice {
    pub motion: Motion,
    pub kind: Kind,
    /// Of all of the prediction unit.
    pub bits: f64,
}

/// A way to code a block.
pub struct Candidate<S> {
    pub cost: f64,
    pub part: PartMode,
    pub choices: Vec<Choice>,
    /// The blocks of the three planes of every transform unit, if any has levels.
    pub residual: Option<Vec<[Trial<S>; 3]>>,
    pub prediction: Rc<Prediction<S>>,
}

/// Position and binary logarithm of the side of a coding block.
pub type Place = (usize, usize, usize);

impl<S: Pixel> Frame<'_, S> {
    /// Skip flag, prediction mode and partition of a coded (not skipped) inter block.
    fn kind_bits(&self, x: usize, y: usize, part: PartMode) -> f64 {
        let rate = self.rate_model();
        let part_bits = match part {
            PartMode::Whole => rate.cost(context::PARTITION, true),
            _ => rate.cost(context::PARTITION, false) + rate.cost(context::PARTITION + 1, part == PartMode::Horizontal),
        };
        self.skip_flag_bits(x, y, false) + rate.cost(context::PREDICTION_MODE, false) + part_bits
    }

    pub fn squared_error(&self, pu: Pu, prediction: &Prediction<S>) -> f64 {
        let mut sum = 0.0;
        for (plane, samples) in prediction.planes.iter().enumerate() {
            let shift = usize::from(plane > 0);
            let stride = self.stride(plane);
            let source = &self.src[plane][(pu.y >> shift) * stride + (pu.x >> shift)..];
            let size = (pu.w >> shift, pu.h >> shift);
            sum += f64::from(S::squared_error((source, stride), (samples, size.0), size));
        }
        sum
    }

    /// Codes what a prediction leaves over in blocks as large as possible. Smaller ones hardly ever pay off.
    fn code_residual(&self, place: Place, prediction: &Prediction<S>) -> Vec<[Trial<S>; 3]> {
        let is_divided = place.2 > LARGEST_TRANSFORM_LOG2;
        let part = |unit: Place| {
            std::array::from_fn(|plane| {
                let coding = Coding {
                    is_intra: false,
                    scan: Scan::Diagonal,
                    coded_context: if plane == 0 {
                        context::LUMA_RESIDUAL + usize::from(!is_divided)
                    } else {
                        context::CHROMA_RESIDUAL + usize::from(is_divided)
                    },
                };
                let block = plane_block(unit, plane);
                if is_divided {
                    let whole = plane_block(place, plane);
                    let samples = prediction.part(plane, whole, block);
                    self.trial(block, &samples, coding)
                } else {
                    self.trial(block, &prediction.planes[plane], coding)
                }
            })
        };
        transform_units(place).into_iter().map(part).collect()
    }

    /// Codes the residual of a prediction, or leaves it out when that is cheaper.
    pub fn with_residual(
        &self,
        (x, y, log2): Place,
        part: PartMode,
        choices: Vec<Choice>,
        prediction: Rc<Prediction<S>>,
    ) -> Candidate<S> {
        let rate = self.rate_model();
        let side_bits = self.kind_bits(x, y, part) + choices.iter().map(|choice| choice.bits).sum::<f64>();
        let is_merged = part == PartMode::Whole && matches!(choices[0].kind, Kind::Merge(_));
        let trials = self.code_residual((x, y, log2), &prediction);
        let mut candidate = Candidate {
            // a merged block without levels would be a skipped one, which is cheaper
            cost: if is_merged {
                f64::INFINITY
            } else {
                self.squared_error(Pu::square(x, y, 1 << log2), &prediction)
                    + self.lambda * (side_bits + rate.cost(context::ROOT_RESIDUAL, false))
            },
            part,
            choices,
            residual: None,
            prediction,
        };
        if trials.iter().flatten().any(Trial::is_coded) {
            // a merged block has its flag only when levels follow
            let flag_bits = if is_merged {
                0.0
            } else {
                rate.cost(context::ROOT_RESIDUAL, true)
            };
            let split_bits = if log2 > LARGEST_TRANSFORM_LOG2 {
                let has = |plane: usize| trials.iter().any(|trials| trials[plane].is_coded());
                rate.cost(context::CHROMA_RESIDUAL, has(1)) + rate.cost(context::CHROMA_RESIDUAL, has(2))
            } else {
                rate.cost(context::SPLIT_TRANSFORM + LARGEST_TRANSFORM_LOG2 - log2, false)
            };
            let trials_of = || trials.iter().flatten();
            let error: f64 = trials_of().map(|trial| trial.squared_error).sum();
            let bits: f64 = trials_of().map(|trial| trial.bits).sum();
            let cost = error + self.lambda * (bits + split_bits + side_bits + flag_bits);
            if cost < candidate.cost {
                candidate.cost = cost;
                candidate.residual = Some(trials);
            }
        }
        candidate
    }

    /// The prediction of a coding block from its parts.
    pub fn assembled(&self, log2: usize, units: &[Pu], choices: &[Choice]) -> Prediction<S> {
        let size = 1 << log2;
        let mut prediction = Prediction::new(size, size);
        for (unit, choice) in units.iter().zip(choices) {
            for (plane, samples) in prediction.planes.iter_mut().enumerate() {
                let shift = usize::from(plane > 0);
                let stride = size >> shift;
                let (x, y) = ((unit.x - units[0].x) >> shift, (unit.y - units[0].y) >> shift);
                self.predict_plane(*unit, plane, &choice.motion, &mut samples[y * stride + x..], stride);
            }
        }
        prediction
    }

    /// Writes a candidate into the picture.
    pub fn finish_inter(&mut self, (x, y, log2): Place, candidate: Candidate<S>) -> (f64, CuData, Rc<Prediction<S>>) {
        let size = 1 << log2;
        let units = Pu::split(Pu::square(x, y, size), candidate.part);
        let skip = matches!(candidate.choices[0].kind, Kind::Skip(_));
        self.set_cells(x, y, size, |cell| {
            cell.done = true;
            cell.inter = true;
            cell.skip = skip;
            cell.cbf = false;
            cell.mode = intra::DC;
            cell.depth = (CTB_LOG2 - log2) as u8;
            cell.tu = (y << 16 | x) as u32;
        });
        let root_cbf = candidate.residual.is_some();
        let mut tus = Vec::new();
        if let Some(residual) = candidate.residual {
            for (unit, trials) in transform_units((x, y, log2)).into_iter().zip(residual) {
                for (plane, trial) in trials.iter().enumerate() {
                    self.store(plane_block(unit, plane), &trial.samples);
                }
                let [luma, cb, cr] = trials.map(|trial| trial.is_coded().then_some(trial.levels));
                let has_luma = luma.is_some();
                let (x, y, log2) = unit;
                self.set_cells(x, y, 1 << log2, |cell| {
                    cell.cbf = has_luma;
                    cell.tu = (y << 16 | x) as u32;
                });
                tus.push(TuData {
                    log2,
                    luma_mode: intra::DC,
                    luma,
                    cb,
                    cr,
                });
            }
        } else {
            for (plane, samples) in candidate.prediction.planes.iter().enumerate() {
                self.store(plane_block((x, y, log2), plane), samples);
            }
        }
        let mut pus = Vec::with_capacity(units.len());
        for (unit, choice) in units.iter().zip(&candidate.choices) {
            let motion = choice.motion;
            self.set_rect(*unit, |cell| {
                cell.motion = motion;
                cell.pu = (unit.y << 16 | unit.x) as u32;
            });
            let (merge_idx, mvd, mvp_flag) = match choice.kind {
                Kind::Skip(index) | Kind::Merge(index) => (Some(index), [[0; 2]; 2], [0; 2]),
                Kind::Coded { predictor, difference } => (None, difference, predictor),
            };
            pus.push(PuInfo {
                merge_idx,
                used: motion.used,
                mvd,
                mvp_flag,
            });
        }
        let unit = CuData {
            inter: Some(InterInfo {
                skip,
                part: candidate.part,
                pus,
                root_cbf,
            }),
            x,
            y,
            log2,
            nxn: false,
            chroma_mode: intra::DC,
            chroma_index: CHROMA_DERIVED,
            tus,
        };
        (candidate.cost, unit, candidate.prediction)
    }
}

/// The transform units of a coding block.
fn transform_units((x, y, log2): Place) -> Vec<Place> {
    if log2 <= LARGEST_TRANSFORM_LOG2 {
        return vec![(x, y, log2)];
    }
    let half = 1 << (log2 - 1);
    let quarters = [(0, 0), (half, 0), (0, half), (half, half)];
    quarters.map(|(right, down)| (x + right, y + down, log2 - 1)).to_vec()
}

/// The part of a coding block in a plane.
const fn plane_block((x, y, log2): Place, plane: usize) -> Block {
    let shift = (plane > 0) as usize;
    Block {
        plane,
        x: x >> shift,
        y: y >> shift,
        log2_side: log2 - shift,
    }
}
