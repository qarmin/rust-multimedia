//! The coding of the residual of blocks, and their reconstruction.

use super::{
    between::NearSamples,
    cdf::CdfContext,
    coef::{Block, MAX_COEFFICIENTS, PADDED, write_type},
    effort::Effort,
    grid::Grid,
    intra::{self, Beyond, FROM_LUMA},
    levels::{LevelPrices, Scale},
    motion::{Area, Motion, Prediction, SIDE, Samples, predict},
    picture::{Planes, Reference},
    pixel::Pixel,
    search::VectorPrices,
    shape::Shape,
    symbols::{PRICE_UNIT, Price},
    syntax::{IntraMode, Leaf, Mode, Part, Rules, put},
    transform::{Kind, TransformType, add_inverse, forward, gain},
};
use crate::encoders::av1::engine::candidates::Later;

const MOST_STEP: i32 = 0xff_ffff;

/// What all threads read while they decide a picture.
pub struct Task<'a, S> {
    pub source: &'a Planes<S>,
    /// By number; the first is never there.
    pub references: [Option<&'a Reference<S>>; 8],
    pub later: Later,
    /// Pairs of references that are averaged.
    pub pairs: Vec<[u8; 2]>,
    pub rules: Rules,
    pub effort: Effort,
    /// Steps of the first coefficient and of the others.
    pub steps: [i32; 2],
    /// Squared error that a bit is worth.
    pub lambda: f32,
}

/// One thread's view of the picture: what is decided so far, as far as this thread needs it.
pub struct Coder<'a, S> {
    pub task: &'a Task<'a, S>,
    pub recon: Planes<S>,
    pub grid: Grid,
    pub cdf: Box<CdfContext>,
    pub prices: Box<LevelPrices>,
    pub vectors: VectorPrices,
    pub room: Box<Room<S>>,
}

/// Most types of transform that are tried for a block.
const MOST_KINDS: usize = 5;

/// Those whose sum is more than this many times the least one are left out.
const MOST_SPREAD: f32 = 1.08;

/// Room to work in, whose contents mean nothing from one block to the next.
pub struct Room<S> {
    /// Of every type of transform that is tried.
    coefficients: Vec<[f32; MAX_COEFFICIENTS]>,
    levels: [i16; MAX_COEFFICIENTS],
    known: [u8; PADDED],
    /// All zero between two uses.
    scaled: [i32; MAX_COEFFICIENTS],
    pub prediction: Prediction<S>,
    /// Predictions that are averaged.
    pub halves: Vec<Box<Samples>>,
    /// The same as samples, where nearly the prediction is enough.
    pub near_halves: Vec<Box<NearSamples<S>>>,
}

impl<S: Pixel> Default for Room<S> {
    fn default() -> Self {
        Self {
            coefficients: vec![[0.0; MAX_COEFFICIENTS]; MOST_KINDS],
            levels: [0; MAX_COEFFICIENTS],
            known: [0; PADDED],
            scaled: [0; MAX_COEFFICIENTS],
            prediction: Prediction::default(),
            halves: Vec::new(),
            near_halves: Vec::new(),
        }
    }
}

/// A coded block of coefficients.
#[derive(Clone, Copy)]
pub struct Coded {
    pub kind: TransformType,
    pub count: usize,
    pub price: u32,
    /// How much the levels lower the squared error.
    pub gain: f32,
}

/// Added to the size of a coefficient before it is cut off to a level.
const ROUNDING: f32 = 0.5;
/// Share of the step that a sample is off when a level is off by one.
const STEPS_PER_SAMPLE: f32 = 8.0;

const fn step_shift(shape: Shape) -> u32 {
    (shape.class() as u32).saturating_sub(2)
}

impl<S: Pixel> Task<'_, S> {
    pub fn cost(&self, price: u32) -> f32 {
        self.lambda * PRICE_UNIT * price as f32
    }

    /// The square of the step of the quantiser in samples.
    pub fn sample_energy(&self) -> f32 {
        (self.steps[1] as f32 / STEPS_PER_SAMPLE).powi(2)
    }

    fn scale(&self, shape: Shape) -> Scale {
        let steps = self.steps.map(|step| step as f32);
        let scale = f32::from(1_u16 << step_shift(shape));
        debug_assert!((gain(shape) * scale - STEPS_PER_SAMPLE).abs() < 0.1);
        Scale {
            inverse_steps: steps.map(|step| scale / step),
            energies: steps.map(|step| (step / STEPS_PER_SAMPLE).powi(2)),
            lambda: self.lambda * PRICE_UNIT,
            rounding: ROUNDING,
        }
    }

    /// The source of a plane from a position on.
    pub fn source(&self, plane: usize, area: Area) -> (&[S], usize) {
        self.source[plane].samples(area.x, area.y)
    }

    /// Predicts a plane of a block from other pictures.
    pub fn predict(&self, plane: usize, leaf: &Leaf, out: &mut Prediction<S>) {
        let Mode::Inter(mode) = &leaf.mode else { return };
        let area = leaf.area(plane);
        let motion = |index: usize| {
            self.references[usize::from(mode.refs[index])].map(|reference| Motion {
                reference,
                vector: mode.vectors[index],
            })
        };
        match (motion(0), motion(1)) {
            (Some(a), Some(b)) => predict(plane, area, mode.filter, &[a, b], out),
            (Some(a), None) => predict(plane, area, mode.filter, &[a], out),
            _ => {}
        }
    }
}

impl Leaf {
    /// The samples of a plane that the block covers.
    pub fn area(&self, plane: usize) -> Area {
        let area = Area {
            x: 4 * self.x,
            y: 4 * self.y,
            width: self.shape.width(),
            height: self.shape.height(),
        };
        if plane > 0 { area.chroma() } else { area }
    }
}

/// The transform of chroma that goes with an intra mode.
pub fn kind_of_mode(mode: u8, shape: Shape) -> TransformType {
    use Kind::{Adst, Dct};
    let kind = match mode {
        // the vertical ones and those that lean towards them
        1 | 5 | 8 | 10 => TransformType(Adst, Dct),
        2 | 6 | 7 | 11 => TransformType(Dct, Adst),
        4 | 9 | 12 => TransformType(Adst, Adst),
        _ => TransformType::DCT,
    };
    if kind.exists(shape) { kind } else { TransformType::DCT }
}

/// The transform of chroma that goes with that of the luma of a block that is predicted from other pictures.
pub fn kind_of_luma(kind: TransformType, shape: Shape) -> TransformType {
    if kind.exists(shape) { kind } else { TransformType::DCT }
}

/// Of the transforms of a residual, all with the same squares, the one with the least sum has gathered the most in few levels.
fn spread(coefficients: &[f32]) -> f32 {
    let (groups, rest) = coefficients.as_chunks::<8>();
    debug_assert!(rest.is_empty());
    let mut sums = [0.0; 8];
    for group in groups {
        for (sum, &value) in sums.iter_mut().zip(group) {
            *sum += value.abs();
        }
    }
    sums.iter().sum()
}

impl<S: Pixel> Coder<'_, S> {
    /// Chooses the levels of a residual with the best of some transforms.
    pub fn code(
        &mut self,
        block: Block,
        residual: (&[i16], usize),
        kinds: &[TransformType],
        out: &mut Vec<i16>,
    ) -> Coded {
        let scale = self.task.scale(block.shape);
        let nothing = Coded {
            kind: TransformType::DCT,
            count: 0,
            price: self.empty_price(block, true),
            gain: 0.0,
        };
        let coded_price = self.empty_price(block, false);
        let mut best = nothing;
        let start = out.len();
        // types that are not coded follow from the block
        let is_free = block.is_chroma || block.codes_type();
        let is_possible = |kind: &TransformType| *kind == TransformType::DCT || is_free && kind.exists(block.shape);
        let mut ranked = [(f32::INFINITY, TransformType::DCT, 0); MOST_KINDS];
        let possible = kinds.iter().copied().filter(is_possible);
        for (place, ((to, coefficients), kind)) in ranked
            .iter_mut()
            .zip(&mut self.room.coefficients)
            .zip(possible)
            .enumerate()
        {
            forward(block.shape, kind, residual, coefficients);
            let (width, height) = block.shape.coded();
            *to = (spread(&coefficients[..width * height]), kind, place);
        }
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        let least = ranked[0].0;
        for (_, kind, place) in ranked
            .into_iter()
            .take(self.task.effort.close_kinds)
            .filter(|ranked| ranked.0 < f32::INFINITY && ranked.0 <= least * MOST_SPREAD)
        {
            let Room {
                coefficients,
                levels,
                known,
                ..
            } = &mut *self.room;
            let coefficients = &coefficients[place];
            let chosen = self
                .prices
                .choose(&self.cdf, block, coefficients, &scale, (levels, known));
            if chosen.count == 0 {
                continue;
            }
            let mut price = Price::default();
            if block.codes_type() {
                write_type(&mut price, &mut self.cdf, block, kind);
            }
            let price = price.total + coded_price + chosen.price;
            if self.task.cost(price) - chosen.gain < self.task.cost(best.price) - best.gain {
                best = Coded {
                    kind,
                    count: chosen.count,
                    price,
                    gain: chosen.gain,
                };
                out.truncate(start);
                out.extend_from_slice(&self.room.levels[..chosen.count]);
            }
        }
        best
    }

    /// What it costs to say whether a block of coefficients has any.
    pub fn empty_price(&self, block: Block, is_empty: bool) -> u32 {
        let cdf = &self.cdf.coef.skip[block.shape.class()][usize::from(block.skip_context)];
        super::symbols::flag_price(*cdf, is_empty)
    }

    /// Adds the levels of a part of a block to its prediction in the reconstruction.
    pub fn add(&mut self, leaf: (usize, usize), part: &Part) {
        if part.levels.is_empty() {
            return;
        }
        let block = Block {
            shape: part.shape,
            is_chroma: part.plane > 0,
            is_inter: true,
            mode: 0,
            skip_context: 0,
            sign_context: 0,
        };
        let shift = step_shift(part.shape);
        let (width, height) = part.shape.coded();
        let coefficients = &mut self.room.scaled[..width * height];
        for (&place, &level) in block.scan().iter().zip(part.levels) {
            let step = self.task.steps[usize::from(place > 0)];
            let level = i32::from(level);
            let size = ((step * level.abs()) & MOST_STEP) >> shift;
            coefficients[usize::from(place)] =
                (size * level.signum()).clamp(S::LEAST_COEFFICIENT, !S::LEAST_COEFFICIENT);
        }
        let (x, y) = sample_place(leaf, part.plane, part.place);
        add_inverse(
            part.shape,
            part.kind,
            coefficients,
            self.recon[part.plane].samples_mut(x, y),
        );
        coefficients.fill(0);
    }

    /// The samples around a part of a block, whose place is in units of its plane.
    pub fn edges(
        &self,
        block: (usize, usize),
        shape: Shape,
        plane: usize,
        place: (usize, usize),
        part: Shape,
    ) -> intra::Edges<S> {
        let shift = usize::from(plane > 0);
        let at = (block.0 + (place.0 << shift), block.1 + (place.1 << shift));
        let beyond = Beyond {
            right: self.grid.has_right(at, part.columns() << shift, block, shape),
            below: self.grid.has_below(at, part.rows() << shift, block, shape),
        };
        intra::Edges::new(&self.recon[plane], sample_place(block, plane, place), part, beyond)
    }

    /// Predicts a part of an intra block into the reconstruction.
    pub fn predict_intra(&mut self, leaf: &Leaf, mode: IntraMode, plane: usize, place: (usize, usize), shape: Shape) {
        let block = (leaf.x, leaf.y);
        let (x, y) = sample_place(block, plane, place);
        if let Some(palette) = leaf.palette.as_ref().filter(|_| plane == 0) {
            palette.paint(leaf.shape, place, shape, self.recon[plane].samples_mut(x, y));
            return;
        }
        let edges = self.edges(block, leaf.shape, plane, place, shape);
        if plane > 0 && mode.chroma == FROM_LUMA {
            let luma = intra::luma_shape(&self.recon[0], (4 * leaf.x, 4 * leaf.y), shape);
            let mean = edges.mean(shape);
            let out = self.recon[plane].samples_mut(x, y);
            intra::from_luma(mean, &luma, mode.alphas[plane - 1], shape, out);
        } else {
            let (mode, turn) = if plane > 0 {
                (mode.chroma, mode.chroma_turn)
            } else {
                (mode.mode, mode.turn)
            };
            edges.predict(shape, mode, turn, self.recon[plane].samples_mut(x, y));
        }
    }

    /// Reconstructs a decided block and takes note of it.
    pub fn commit(&mut self, leaf: &Leaf) {
        let place = (leaf.x, leaf.y);
        match &leaf.mode {
            Mode::Inter(_) => {
                for plane in 0..3 {
                    let area = leaf.area(plane);
                    let prediction = &mut self.room.prediction;
                    self.task.predict(plane, leaf, prediction);
                    let (out, stride) = self.recon[plane].samples_mut(area.x, area.y);
                    for (to, from) in out
                        .chunks_mut(stride)
                        .zip(prediction.samples.chunks(SIDE))
                        .take(area.height)
                    {
                        to[..area.width].copy_from_slice(&from[..area.width]);
                    }
                }
                for part in leaf.parts() {
                    self.add(place, &part);
                }
            }
            Mode::Intra(mode) if leaf.is_skipped() => {
                let transform = leaf.transform();
                for unit in leaf.shape.tiles(transform) {
                    self.predict_intra(leaf, *mode, 0, unit, transform);
                }
                for plane in 1..3 {
                    self.predict_intra(leaf, *mode, plane, (0, 0), leaf.shape.chroma());
                }
            }
            Mode::Intra(mode) => {
                for part in leaf.parts() {
                    self.predict_intra(leaf, *mode, part.plane, part.place, part.shape);
                    self.add(place, &part);
                }
            }
        }
        put(&mut self.grid, leaf);
    }
}

fn sample_place(block: (usize, usize), plane: usize, place: (usize, usize)) -> (usize, usize) {
    let shift = usize::from(plane > 0);
    (4 * ((block.0 >> shift) + place.0), 4 * ((block.1 >> shift) + place.1))
}
