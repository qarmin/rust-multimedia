//! Choice of the modes of a block with intra prediction.

use crate::encoders::hevc::engine::{
    block::{Block, Coding, Trial},
    cabac::context,
    frame::{CTB_LOG2, CuData, Frame, MIN_CB_LOG2, TuData},
    intra::{DC, FIRST_ANGULAR, HORIZONTAL, MODES, PLANAR, Surroundings, VERTICAL},
    pixel::Pixel,
    scan::Scan,
};

/// Value of `intra_chroma_pred_mode` for the mode of luma.
pub const CHROMA_DERIVED: u8 = 4;
const CHROMA_EXPLICIT: [u8; 4] = [PLANAR, VERTICAL, HORIZONTAL, DC];
/// Stands for an explicit mode that is that of luma, table 8-2.
const CHROMA_REPLACEMENT: u8 = 34;
const CHROMA_INDEX_BITS: f64 = 2.0;
/// Distance of the directions that are looked at first.
const COARSE_STEP: usize = 4;
/// Then come those on both sides of the best one.
const FINER_STEPS: [u8; 2] = [2, 1];
/// Modes that are coded to find the best one.
const FINALISTS: usize = 2;
/// Those which look worse than the best one times this are not.
const FINALIST_LIMIT: f32 = 1.5;
const LARGEST_AREA: usize = 1024;
/// Side of a block with a mode for each of its quarters.
const QUARTERS_LOG2: usize = 2;

fn chroma_mode(index: u8, luma_mode: u8) -> u8 {
    match CHROMA_EXPLICIT.get(usize::from(index)) {
        None => luma_mode,
        Some(&mode) if mode == luma_mode => CHROMA_REPLACEMENT,
        Some(&mode) => mode,
    }
}

/// The modes that are cheap to code next to blocks with these, clause 8.4.2.
pub fn likely_modes(left: Option<u8>, above: Option<u8>) -> [u8; 3] {
    let (left, above) = (left.unwrap_or(DC), above.unwrap_or(DC));
    if left != above {
        let third = [PLANAR, DC, VERTICAL]
            .into_iter()
            .find(|&mode| mode != left && mode != above);
        return [left, above, third.unwrap_or(VERTICAL)];
    }
    if left < FIRST_ANGULAR {
        return [PLANAR, DC, VERTICAL];
    }
    // the ones next to it, where the last mode is followed by the third
    let turned = |by: u8| FIRST_ANGULAR + (left - FIRST_ANGULAR + by) % 32;
    [left, turned(31), turned(1)]
}

/// Cheap costs of modes, the best one first.
struct Ranking {
    found: Vec<(f32, u8)>,
}

impl Ranking {
    fn has(&self, mode: u8) -> bool {
        self.found.iter().any(|&(_, known)| known == mode)
    }

    fn sort(&mut self) {
        self.found.sort_unstable_by(|one, other| one.0.total_cmp(&other.0));
    }
}

struct Chroma<S> {
    cost: f64,
    index: u8,
    mode: u8,
    trials: [Trial<S>; 2],
}

fn levels_of<S>(trial: Trial<S>) -> Option<Vec<i16>> {
    trial.is_coded().then_some(trial.levels)
}

impl<S: Pixel> Frame<'_, S> {
    pub fn neighbour_modes(&self, x: usize, y: usize) -> (Option<u8>, Option<u8>) {
        let left = (x > 0).then(|| self.cell(x - 1, y).mode);
        let above = (y > 0 && (y - 1) >> CTB_LOG2 == y >> CTB_LOG2).then(|| self.cell(x, y - 1).mode);
        (left, above)
    }

    fn mode_bits(&self, likely: [u8; 3], mode: u8) -> f64 {
        let place = likely.iter().position(|&likely| likely == mode);
        let index_bits = match place {
            Some(0) => 1.0,
            Some(_) => 2.0,
            None => 5.0,
        };
        self.rate_model().cost(context::LIKELY_INTRA_MODE, place.is_some()) + index_bits
    }

    /// Ranks modes by the Hadamard transform of what they leave over: some directions at first, then those next to the best ones.
    fn rank_modes(
        &self,
        surroundings: &mut Surroundings<S>,
        (x, y): (usize, usize),
        log2_side: usize,
        likely: [u8; 3],
    ) -> Ranking {
        let side = 1 << log2_side;
        let source = (&self.src[0][y * self.width + x..], self.width);
        let weight = self.lambda.sqrt();
        let mut prediction = [S::default(); LARGEST_AREA];
        let mut ranking = Ranking {
            found: Vec::with_capacity(usize::from(MODES)),
        };
        let mut look = |mode: u8, ranking: &mut Ranking| {
            if mode < MODES && !ranking.has(mode) {
                surroundings.predict(mode, &mut prediction);
                let error = S::transformed_difference(source, (&prediction, side), (side, side));
                let cost = f64::from(error) + weight * self.mode_bits(likely, mode);
                ranking.found.push((cost as f32, mode));
            }
        };
        for mode in [PLANAR, DC]
            .into_iter()
            .chain((FIRST_ANGULAR..MODES).step_by(COARSE_STEP))
            .chain(likely)
        {
            look(mode, &mut ranking);
        }
        ranking.sort();
        for distance in FINER_STEPS {
            let (_, centre) = ranking.found[0];
            if centre >= FIRST_ANGULAR {
                look(centre - distance, &mut ranking);
                look(centre + distance, &mut ranking);
                ranking.sort();
            }
        }
        ranking
    }

    /// Codes a luma block with the best mode and returns its cost with that of the mode.
    fn code_luma(&mut self, (x, y): (usize, usize), log2_side: usize, is_quarter: bool) -> (f64, f64, TuData) {
        let side = 1 << log2_side;
        let mut surroundings = self.surroundings(0, (x, y), log2_side);
        let (left, above) = self.neighbour_modes(x, y);
        let likely = likely_modes(left, above);
        let ranking = self.rank_modes(&mut surroundings, (x, y), log2_side, likely);
        let guess = f64::from(ranking.found[0].0);
        let mut prediction = [S::default(); LARGEST_AREA];
        let block = Block {
            plane: 0,
            x,
            y,
            log2_side,
        };
        let limit = ranking.found[0].0 * FINALIST_LIMIT;
        let finalists = ranking.found.iter().take(FINALISTS).filter(|&&(cost, _)| cost <= limit);
        let (cost, mode, trial) = finalists
            .map(|&(_, mode)| {
                let coding = Coding {
                    is_intra: true,
                    scan: Scan::of_mode(mode, log2_side, true),
                    coded_context: context::LUMA_RESIDUAL + usize::from(!is_quarter),
                };
                surroundings.predict(mode, &mut prediction);
                let trial = self.trial(block, &prediction, coding);
                let cost = trial.squared_error + self.lambda * (trial.bits + self.mode_bits(likely, mode));
                (cost, mode, trial)
            })
            .min_by(|one, other| one.0.total_cmp(&other.0))
            .expect("modes were ranked");
        self.store(block, &trial.samples);
        self.set_cells(x, y, side, |cell| {
            cell.done = true;
            cell.mode = mode;
            cell.inter = false;
            cell.skip = false;
            cell.cbf = false;
        });
        let unit = TuData {
            log2: log2_side,
            luma_mode: mode,
            luma: levels_of(trial),
            cb: None,
            cr: None,
        };
        (cost, guess, unit)
    }

    /// Codes both chroma blocks with the best mode; position and size are those of the planes.
    fn code_chroma(&mut self, (x, y): (usize, usize), log2_side: usize, luma_mode: u8) -> Chroma<S> {
        let side = 1 << log2_side;
        let mut surroundings = [1, 2].map(|plane| self.surroundings(plane, (x, y), log2_side));
        let mut predictions = [[S::default(); LARGEST_AREA / 4]; 2];
        let mode_bits = |index: u8| {
            let is_explicit = index != CHROMA_DERIVED;
            self.rate_model().cost(context::CHROMA_INTRA_MODE, is_explicit)
                + if is_explicit { CHROMA_INDEX_BITS } else { 0.0 }
        };
        let weight = self.lambda.sqrt();
        let mut ranking: [(f64, u8); 5] = std::array::from_fn(|index| {
            let index = index as u8;
            let mut cost = weight * mode_bits(index);
            for (plane, (surroundings, prediction)) in surroundings.iter_mut().zip(&mut predictions).enumerate() {
                surroundings.predict(chroma_mode(index, luma_mode), prediction);
                let stride = self.stride(1);
                let source = (&self.src[plane + 1][y * stride + x..], stride);
                cost += f64::from(S::transformed_difference(source, (prediction, side), (side, side)));
            }
            (cost, index)
        });
        ranking.sort_unstable_by(|one, other| one.0.total_cmp(&other.0));
        let best = ranking
            .iter()
            .take(FINALISTS)
            .map(|&(_, index)| {
                let mode = chroma_mode(index, luma_mode);
                let coding = Coding {
                    is_intra: true,
                    scan: Scan::of_mode(mode, log2_side, false),
                    coded_context: context::CHROMA_RESIDUAL,
                };
                let mut trial = |plane: usize| {
                    let prediction = &mut predictions[plane - 1];
                    surroundings[plane - 1].predict(mode, prediction);
                    self.trial(Block { plane, x, y, log2_side }, prediction, coding)
                };
                let trials = [trial(1), trial(2)];
                let error: f64 = trials.iter().map(|trial| trial.squared_error).sum();
                let bits: f64 = trials.iter().map(|trial| trial.bits).sum();
                Chroma {
                    cost: error + self.lambda * (bits + mode_bits(index)),
                    index,
                    mode,
                    trials,
                }
            })
            .min_by(|one, other| one.cost.total_cmp(&other.cost))
            .expect("modes were ranked");
        for (plane, trial) in (1..).zip(&best.trials) {
            self.store(Block { plane, x, y, log2_side }, &trial.samples);
        }
        best
    }

    /// Codes a block with intra prediction, on the whole or with a mode for each quarter of luma, and leaves it in the picture. Returns its cost, and
    /// that of the prediction in units of absolute differences.
    pub fn code_intra(&mut self, (x, y): (usize, usize), log2: usize, has_quarters: bool) -> (f64, f64, CuData) {
        let mut cost = self.lambda * self.intra_kind_bits((x, y), log2, has_quarters);
        let mut guess = 0.0;
        let mut tus = Vec::with_capacity(4);
        if has_quarters {
            for quarter in 0..4 {
                let at = (x + (quarter & 1) * 4, y + (quarter >> 1) * 4);
                let (luma_cost, luma_guess, unit) = self.code_luma(at, QUARTERS_LOG2, true);
                cost += luma_cost;
                guess += luma_guess;
                tus.push(unit);
            }
        } else {
            let (luma_cost, luma_guess, unit) = self.code_luma((x, y), log2, false);
            cost += luma_cost;
            guess += luma_guess;
            tus.push(unit);
        }
        let chroma = self.code_chroma((x / 2, y / 2), log2 - 1, tus[0].luma_mode);
        cost += chroma.cost;
        if let Some(last) = tus.last_mut() {
            [last.cb, last.cr] = chroma.trials.map(levels_of);
        }
        self.set_cells(x, y, 1 << log2, |cell| {
            cell.depth = (CTB_LOG2 - log2) as u8;
            cell.tu = (y << 16 | x) as u32;
            cell.pu = cell.tu;
        });
        let unit = CuData {
            inter: None,
            x,
            y,
            log2,
            nxn: has_quarters,
            chroma_mode: chroma.mode,
            chroma_index: chroma.index,
            tus,
        };
        (cost, guess, unit)
    }

    /// Codes a block larger than any transform, whose quarters are predicted one after another with the same mode. Returns its cost.
    pub fn code_divided_intra(&mut self, (x, y): (usize, usize), log2: usize, mode: u8) -> (f64, CuData) {
        let (left, above) = self.neighbour_modes(x, y);
        let mode_bits = self.mode_bits(likely_modes(left, above), mode)
            + self.rate_model().cost(context::CHROMA_INTRA_MODE, false)
            + self.intra_kind_bits((x, y), log2, false);
        let mut cost = self.lambda * mode_bits;
        let half = 1 << (log2 - 1);
        let mut tus = Vec::with_capacity(4);
        for (x, y) in [(x, y), (x + half, y), (x, y + half), (x + half, y + half)] {
            let trials = [0, 1, 2].map(|plane| {
                let shift = usize::from(plane > 0);
                let block = Block {
                    plane,
                    x: x >> shift,
                    y: y >> shift,
                    log2_side: log2 - 1 - shift,
                };
                let coding = Coding {
                    is_intra: true,
                    scan: Scan::Diagonal,
                    coded_context: if plane == 0 {
                        context::LUMA_RESIDUAL
                    } else {
                        context::CHROMA_RESIDUAL + 1
                    },
                };
                let mut prediction = [S::default(); LARGEST_AREA];
                let mut surroundings = self.surroundings(plane, (block.x, block.y), block.log2_side);
                surroundings.predict(mode, &mut prediction);
                let trial = self.trial(block, &prediction, coding);
                self.store(block, &trial.samples);
                cost += trial.squared_error + self.lambda * trial.bits;
                trial
            });
            self.set_cells(x, y, half, |cell| {
                cell.done = true;
                cell.mode = mode;
                cell.inter = false;
                cell.skip = false;
                cell.cbf = false;
                cell.depth = (CTB_LOG2 - log2) as u8;
                cell.tu = (y << 16 | x) as u32;
                cell.pu = cell.tu;
            });
            let [luma, cb, cr] = trials.map(levels_of);
            tus.push(TuData {
                log2: log2 - 1,
                luma_mode: mode,
                luma,
                cb,
                cr,
            });
        }
        let unit = CuData {
            inter: None,
            x,
            y,
            log2,
            nxn: false,
            chroma_mode: mode,
            chroma_index: CHROMA_DERIVED,
            tus,
        };
        (cost, unit)
    }

    /// Bits that tell that a block has intra prediction, and whether it has quarters.
    fn intra_kind_bits(&self, (x, y): (usize, usize), log2: usize, has_quarters: bool) -> f64 {
        let rate = self.rate_model();
        let mut bits = 0.0;
        if self.p_slice {
            bits += self.skip_flag_bits(x, y, false) + rate.cost(context::PREDICTION_MODE, true);
        }
        if log2 == MIN_CB_LOG2 {
            bits += rate.cost(context::PARTITION, !has_quarters);
        }
        bits
    }
}
