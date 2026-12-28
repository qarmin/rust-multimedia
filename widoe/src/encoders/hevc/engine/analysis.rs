//! Division of a coding tree into blocks and their kinds, with the reconstruction as a side effect.

use crate::encoders::hevc::engine::{
    cabac::{Estimate, context},
    frame::{CB_SIZES, CTB_LOG2, Cell, CuData, Frame, MIN_CB_LOG2, ZONE_LOG2},
    intra,
    pixel::Pixel,
    prediction::Prediction,
    syntax::LARGEST_TRANSFORM_LOG2,
};

/// A block is not coded as a whole when its prediction is worse than that of its quarters times this.
const PARENT_CHANCE: f64 = 1.05;
/// Blocks of 64, 32, 16 and 8 samples are not divided when each sample is predicted with a smaller error than this, times the root of lambda.
const QUIET_ERROR: [f64; CB_SIZES] = [0.3, 0.4, 0.8, 0.0];
/// Modes that tell whether it is worth trying intra prediction.
const QUICK_MODES: [u8; 8] = [
    intra::PLANAR,
    intra::DC,
    intra::HORIZONTAL,
    intra::VERTICAL,
    2,
    18,
    34,
    6,
];

/// A saved part of the picture.
pub struct Snap<S> {
    x: usize,
    y: usize,
    w: usize,
    planes: [Vec<S>; 3],
    cells: Vec<Cell>,
}

/// How a block is coded best.
pub struct Outcome {
    pub cost: f64,
    /// Cost of the prediction before a residual is coded, in units of absolute differences.
    guess: f64,
    pub units: Vec<CuData>,
    has_intra: bool,
}

impl Outcome {
    fn of(cost: f64, guess: f64, unit: CuData) -> Self {
        Self {
            cost,
            guess,
            has_intra: unit.inter.is_none(),
            units: vec![unit],
        }
    }
}

/// The best way to code a block so far. As long as it has no copy it is still in the picture.
struct Best<S> {
    outcome: Option<Outcome>,
    copy: Option<Snap<S>>,
}

impl<S: Pixel> Best<S> {
    const fn new() -> Self {
        Self {
            outcome: None,
            copy: None,
        }
    }

    /// Lets something else be tried in the picture.
    fn make_room(&mut self, frame: &mut Frame<S>, (x, y, size): (usize, usize, usize)) {
        if self.outcome.is_some() && self.copy.is_none() {
            self.copy = Some(frame.save(x, y, size));
        }
        frame.forget(x, y, size);
    }

    /// Takes what was just coded in the picture if it is better.
    fn keep_better(&mut self, outcome: Outcome) {
        if self.outcome.as_ref().is_none_or(|best| outcome.cost < best.cost) {
            self.outcome = Some(outcome);
            self.copy = None;
        }
    }

    /// Brings the best way back into the picture.
    fn finish(self, frame: &mut Frame<S>) -> Outcome {
        if let Some(copy) = &self.copy {
            frame.restore(copy);
        }
        self.outcome.expect("a block is coded in at least one way")
    }
}

/// The intra modes that a block larger than any transform may have: those of its quarters, unless these were divided or predicted otherwise.
fn shared_modes(quarters: &[CuData]) -> Vec<u8> {
    let is_plain = |unit: &CuData| unit.inter.is_none() && unit.log2 == LARGEST_TRANSFORM_LOG2;
    if !quarters.iter().all(is_plain) {
        return Vec::new();
    }
    let mut modes: Vec<u8> = quarters.iter().map(|unit| unit.tus[0].luma_mode).collect();
    modes.sort_unstable();
    modes.dedup();
    modes
}

impl<S: Pixel> Frame<'_, S> {
    /// The state of a block, or of its part inside of the picture.
    pub fn save(&self, x: usize, y: usize, size: usize) -> Snap<S> {
        let (w, h) = (size.min(self.width - x), size.min(self.height - y));
        let planes = std::array::from_fn(|plane| {
            let (stride, shift) = (self.stride(plane), usize::from(plane > 0));
            let mut samples = Vec::with_capacity((w * h) >> (2 * shift));
            for row in (y >> shift..).take(h >> shift) {
                samples.extend_from_slice(&self.rec[plane][row * stride + (x >> shift)..][..w >> shift]);
            }
            samples
        });
        let mut cells = Vec::with_capacity((w * h) >> 4);
        for row in (y >> 2..).take(h >> 2) {
            cells.extend_from_slice(&self.cells[row * self.w4 + (x >> 2)..][..w >> 2]);
        }
        Snap { x, y, w, planes, cells }
    }

    pub fn restore(&mut self, snap: &Snap<S>) {
        for (plane, samples) in snap.planes.iter().enumerate() {
            let (stride, shift) = (self.stride(plane), usize::from(plane > 0));
            let width = snap.w >> shift;
            for (row, samples) in (snap.y >> shift..).zip(samples.chunks_exact(width)) {
                self.rec[plane][row * stride + (snap.x >> shift)..][..width].copy_from_slice(samples);
            }
        }
        let width = snap.w >> 2;
        for (row, cells) in (snap.y >> 2..).zip(snap.cells.chunks_exact(width)) {
            self.cells[row * self.w4 + (snap.x >> 2)..][..width].copy_from_slice(cells);
        }
    }

    /// Lets a block count as not coded yet. Its samples may stay, as nothing looks at those of such blocks.
    fn forget(&mut self, x: usize, y: usize, size: usize) {
        self.set_cells(x, y, size, |cell| cell.done = false);
    }

    pub fn rate_model(&self) -> &Estimate {
        self.rate.as_ref().expect("rate model exists while analysing")
    }

    pub fn split_flag_bits(&self, x: usize, y: usize, log2: usize, split: bool) -> f64 {
        let depth = (CTB_LOG2 - log2) as u8;
        let left = x > 0 && self.cell(x - 1, y).depth > depth;
        let above = y > 0 && self.cell(x, y - 1).depth > depth;
        self.rate_model()
            .cost(context::SPLIT_CODING + usize::from(left) + usize::from(above), split)
    }

    pub fn skip_flag_bits(&self, x: usize, y: usize, skip: bool) -> f64 {
        let left = x > 0 && self.cell(x - 1, y).skip;
        let above = y > 0 && self.cell(x, y - 1).skip;
        self.rate_model()
            .cost(context::SKIP + usize::from(left) + usize::from(above), skip)
    }

    /// Difference of a prediction of luma to the source.
    fn difference(&self, x: usize, y: usize, size: usize, prediction: &Prediction<S>) -> u32 {
        let source = (&self.src[0][y * self.width + x..], self.width);
        S::difference(source, (&prediction.planes[0], size), (size, size))
    }

    /// Whether one of the plain modes predicts luma nearly as well as another picture does.
    fn intra_promises(&self, x: usize, y: usize, log2: usize, inter: u32) -> bool {
        let size = 1 << log2;
        let limit = inter as f32 * self.effort.intra_chance;
        let mut surroundings = self.surroundings(0, (x, y), log2);
        let source = (&self.src[0][y * self.width + x..], self.width);
        let mut prediction = [S::default(); 1024];
        QUICK_MODES.into_iter().any(|mode| {
            surroundings.predict(mode, &mut prediction);
            (S::difference(source, (&prediction, size), (size, size)) as f32) < limit
        })
    }

    /// Finds the best way to code a block and leaves it in the picture.
    pub fn analyze_cu(&mut self, x: usize, y: usize, log2: usize) -> Outcome {
        if log2 >= ZONE_LOG2 {
            self.enter_zone(x, y, log2);
        }
        let size = 1 << log2;
        let fits = x + size <= self.width && y + size <= self.height;
        let is_largest = log2 > LARGEST_TRANSFORM_LOG2;
        if !fits {
            return self.analyze_quarters(x, y, log2, 0.0);
        }
        let has_quarters = log2 > MIN_CB_LOG2;
        let split_cost = |split: bool| {
            if has_quarters {
                self.lambda * self.split_flag_bits(x, y, log2, split)
            } else {
                0.0
            }
        };
        let (whole_cost, quarters_cost) = (split_cost(false), split_cost(true));
        let mut look = self.p_slice.then(|| self.look_inter((x, y, log2)));
        let quiet = self.lambda.sqrt() * self.effort.quiet * QUIET_ERROR[CTB_LOG2 - log2] * (1 << (2 * log2)) as f64;
        let is_settled = look.as_ref().is_some_and(|look| look.is_settled || look.guess < quiet);
        let mut best = Best::new();
        let mut motions = None;
        let mut modes = Vec::new();
        if has_quarters && !is_settled {
            let mut quarters = self.analyze_quarters(x, y, log2, quarters_cost);
            let has_intra = quarters.units.iter().any(|unit| unit.inter.is_none());
            if is_largest {
                modes = shared_modes(&quarters.units);
            }
            if look
                .as_ref()
                .is_some_and(|look| look.guess > quarters.guess * PARENT_CHANCE)
            {
                return quarters;
            }
            motions = Some(std::array::from_fn(|quarter| {
                let cell = self.cell(x + (quarter & 1) * size / 2, y + (quarter >> 1) * size / 2);
                cell.inter.then_some(cell.motion)
            }));
            quarters.has_intra = has_intra;
            best.keep_better(quarters);
        }
        if log2 > ZONE_LOG2 {
            self.enter_zone(x, y, log2);
        }
        if let Some(look) = look.take() {
            let has_intra = best.outcome.as_ref().is_none_or(|quarters| quarters.has_intra);
            best.make_room(self, (x, y, size));
            let guess = look.guess;
            let (cost, unit, prediction) = self.code_inter(look, motions);
            let has_residual = unit.inter.as_ref().is_some_and(|info| info.root_cbf);
            let is_final = !has_residual || !has_intra || is_largest && modes.is_empty();
            let difference = (!is_final && !is_largest).then(|| self.difference(x, y, size, &prediction));
            best.keep_better(Outcome::of(cost + whole_cost, guess, unit));
            if is_final || difference.is_some_and(|difference| !self.intra_promises(x, y, log2, difference)) {
                return best.finish(self);
            }
        }
        if is_largest {
            for mode in modes {
                best.make_room(self, (x, y, size));
                let (cost, unit) = self.code_divided_intra((x, y), log2, mode);
                best.keep_better(Outcome::of(cost + whole_cost, f64::INFINITY, unit));
            }
            return best.finish(self);
        }
        let may_divide = log2 == MIN_CB_LOG2 && (self.effort.has_intra_quarters || !self.p_slice);
        let ways = if may_divide { 2 } else { 1 };
        for has_quarters in [false, true].into_iter().take(ways) {
            best.make_room(self, (x, y, size));
            let (cost, guess, unit) = self.code_intra((x, y), log2, has_quarters);
            // in pictures of motion quarters win only where the whole block does well already
            let is_plain = unit.tus[0].luma.is_none()
                || self.p_slice && best.outcome.as_ref().is_some_and(|best| cost + whole_cost > best.cost);
            best.keep_better(Outcome::of(cost + whole_cost, guess, unit));
            if is_plain {
                break;
            }
        }
        best.finish(self)
    }

    fn analyze_quarters(&mut self, x: usize, y: usize, log2: usize, cost: f64) -> Outcome {
        let half = 1 << (log2 - 1);
        let mut outcome = Outcome {
            cost,
            guess: 0.0,
            units: Vec::with_capacity(4),
            has_intra: false,
        };
        for quarter in 0..4 {
            let (x, y) = (x + (quarter & 1) * half, y + (quarter >> 1) * half);
            if x < self.width && y < self.height {
                let part = self.analyze_cu(x, y, log2 - 1);
                outcome.cost += part.cost;
                outcome.guess += part.guess;
                outcome.units.extend(part.units);
            }
        }
        outcome
    }
}
