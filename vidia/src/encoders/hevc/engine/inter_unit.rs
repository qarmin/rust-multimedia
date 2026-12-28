//! Mode decision of an inter coded block of a P or B slice.

use std::rc::Rc;

use crate::encoders::hevc::engine::{
    cabac::{Estimate, context},
    frame::{CTB_LOG2, CuData, Frame, PartMode},
    inter::{Hidden, Motion, Mv, Pu},
    inter_candidate::{Candidate, Choice, Kind, Place},
    kernels::{self, Samples},
    motion::{Search, mvd_bits},
    pixel::Pixel,
    prediction::Prediction,
    reference::RefPlane,
    syntax::{merge_idx, mvd_coding},
};

/// Merge candidates that are tried for skipping, all but the first only when their guess is below the best one times `SKIP_CHANCE`.
const SKIPS: usize = 2;
const SKIP_CHANCE: f64 = 1.02;
/// Motion that differs by up to so many quarters of a sample counts as the same.
const NEAR: i32 = 4;

/// A choice with its cost before a residual is coded, in units of absolute differences.
#[derive(Clone, Copy, Debug)]
struct Guess {
    choice: Choice,
    cost: f64,
}

/// What is known about a block before it is coded.
pub struct InterLook<S> {
    place: Place,
    best: Candidate<S>,
    /// Lowest cost before a residual is coded, in units of absolute differences.
    pub guess: f64,
    /// Motions whose residual was not coded yet.
    left: Vec<Choice>,
    hints: Hints,
    /// The block is skipped and it is not worth looking at its quarters.
    pub is_settled: bool,
}

impl<S> InterLook<S> {
    fn is_skipped(&self) -> bool {
        matches!(self.best.choices[0].kind, Kind::Skip(_))
    }
}

/// Whether the motions of quarters suggest a block with these two parts: each has one motion, but not the same.
fn is_divided(quarters: &[Option<Motion>; 4], part: PartMode) -> bool {
    let is_near = |one: usize, other: usize| match (&quarters[one], &quarters[other]) {
        (Some(one), Some(other)) => {
            one.used == other.used
                && (0..2).all(|list| (0..2).all(|axis| (one.mv[list][axis] - other.mv[list][axis]).abs() <= NEAR))
        }
        _ => false,
    };
    let (first, second, across) = match part {
        PartMode::Vertical => (is_near(0, 2), is_near(1, 3), is_near(0, 1)),
        _ => (is_near(0, 1), is_near(2, 3), is_near(0, 2)),
    };
    first && second && !across
}

/// Vectors that a block found, for the blocks in it.
pub type Hints = [Option<Mv>; 2];

impl<S: Pixel> Frame<'_, S> {
    fn counted(&self, write: impl FnOnce(&mut Estimate)) -> f64 {
        let mut estimate = self.rate_model().restarted();
        write(&mut estimate);
        estimate.bits()
    }

    /// Guesses the cost of a motion from its luma, with the mean of nearby samples in place of those between them.
    fn guess(&self, pu: Pu, choice: Choice) -> Guess {
        const SMALL: usize = 256;
        // clearing room for the largest block would take longer than the guess for a small one
        let error = if pu.w * pu.h <= SMALL {
            self.near_difference(pu, &choice.motion, &mut [[S::default(); SMALL]; 3])
        } else {
            self.near_difference(pu, &choice.motion, &mut [[S::default(); 1 << (2 * CTB_LOG2)]; 3])
        };
        Guess {
            choice,
            cost: f64::from(error) + self.lambda.sqrt() * choice.bits,
        }
    }

    fn near_difference<const AREA: usize>(&self, pu: Pu, motion: &Motion, room: &mut [[S; AREA]; 3]) -> u32 {
        let source = (&self.src[0][pu.y * self.width + pu.x..], self.width);
        let size = (pu.w, pu.h);
        let [first, second, both] = room;
        let one = |list, room| near(self.ref_plane(list, 0), pu, motion.mv[list], room);
        let prediction = match motion.used {
            [true, true] => {
                kernels::mean(one(0, first), one(1, second), size, both);
                (&both[..], pu.w)
            }
            [true, false] => one(0, first),
            _ => one(1, first),
        };
        S::transformed_difference(source, prediction, size)
    }

    /// Bits of the inter prediction direction of a B slice.
    fn direction_bits(&self, pu: Pu, log2: usize, motion: &Motion) -> f64 {
        if !self.b_slice {
            return 0.0;
        }
        let rate = self.rate_model();
        let by_depth = context::DIRECTION + (CTB_LOG2 - log2);
        let is_both = motion.used == [true, true];
        let mut bits = 0.0;
        if !pu.uni_only() {
            bits += rate.cost(by_depth, is_both);
        }
        if !is_both {
            bits += rate.cost(context::DIRECTION + 4, motion.used[1]);
        }
        bits
    }

    /// The way to code a motion with a predictor and a difference.
    fn coded(&self, pu: Pu, log2: usize, motion: Motion, predictors: &[[Mv; 2]; 2]) -> Choice {
        let rate = self.rate_model();
        let (mut predictor, mut difference) = ([0; 2], [[0; 2]; 2]);
        let mut bits = rate.cost(context::MERGE, false) + self.direction_bits(pu, log2, &motion);
        for list in (0..2).filter(|&list| motion.used[list]) {
            let to = |from: Mv| [motion.mv[list][0] - from[0], motion.mv[list][1] - from[1]];
            let differences = predictors[list].map(to);
            predictor[list] = usize::from(mvd_bits(differences[1]) < mvd_bits(differences[0]));
            difference[list] = differences[predictor[list]];
            bits += self.counted(|estimate| mvd_coding(estimate, difference[list]))
                + rate.cost(context::PREDICTOR, predictor[list] == 1);
        }
        Choice {
            motion,
            kind: Kind::Coded { predictor, difference },
            bits,
        }
    }

    /// The merge candidates that differ from each other.
    fn merged(&self, merge: &[Motion]) -> Vec<Choice> {
        let flag_bits = self.rate_model().cost(context::MERGE, true);
        (0..merge.len())
            .filter(|&index| !merge[..index].contains(&merge[index]))
            .map(|index| Choice {
                motion: merge[index],
                kind: Kind::Merge(index),
                bits: flag_bits + self.counted(|estimate| merge_idx(estimate, index)),
            })
            .collect()
    }

    /// The best motion that is found by searching. Leaves the vectors for each list in `hints`, whose vectors it starts from.
    fn searched(&self, pu: Pu, log2: usize, merge: &[Motion], hints: &mut Hints, looks_far: bool) -> Guess {
        let lists = if self.b_slice { 2 } else { 1 };
        let mut predictors = [[[0; 2]; 2]; 2];
        let mut guesses = Vec::with_capacity(4);
        for list in 0..lists {
            predictors[list] = self.amvp_candidates(pu, list);
            let starts: Vec<Mv> = merge
                .iter()
                .filter(|motion| motion.used[list])
                .map(|motion| motion.mv[list])
                .chain(predictors[list])
                .chain(hints[list])
                .collect();
            let (vector, _) = self.motion_search(
                pu,
                &Search {
                    list,
                    starts: &starts,
                    mvp: predictors[list][0],
                    other: None,
                    looks_far,
                    is_new: hints[list].is_none(),
                },
            );
            hints[list] = Some(vector);
            guesses.push(self.guess(pu, self.coded(pu, log2, Motion::uni(list, vector), &predictors)));
        }
        if let [Some(first), Some(second)] = *hints
            && self.b_slice
            && !pu.uni_only()
        {
            let both = self.guess(pu, self.coded(pu, log2, Motion::bi(first, second), &predictors));
            if let Some(alone) = cheapest(guesses.iter().copied()).filter(|alone| alone.cost < both.cost) {
                return alone;
            }
            guesses.push(both);
            if !self.effort.refines_pairs {
                return both;
            }
            // the second vector once more, now for the mean of both
            let other = self.predict_one(pu, 0, first);
            let search = Search {
                list: 1,
                starts: &[second],
                mvp: predictors[1][0],
                other: Some(&other),
                looks_far: false,
                is_new: false,
            };
            let (better, _) = self.motion_search(pu, &search);
            if better != second {
                guesses.push(self.guess(pu, self.coded(pu, log2, Motion::bi(first, better), &predictors)));
            }
        }
        cheapest(guesses).expect("list 0 is searched")
    }

    /// Looks for the motion of a block as a whole, without a residual for now.
    pub fn look_inter(&mut self, place: Place) -> InterLook<S> {
        let (x, y, log2) = place;
        let pu = Pu::square(x, y, 1 << log2);
        let merge = self.merge_candidates(pu, Hidden::default());
        let choices = self.merged(&merge);
        let mut merged: Vec<Guess> = choices.into_iter().map(|choice| self.guess(pu, choice)).collect();
        merged.sort_unstable_by(|one, other| one.cost.total_cmp(&other.cost));
        let mut best = None::<Candidate<S>>;
        let mut prediction = None;
        let limit = merged[0].cost * SKIP_CHANCE;
        let promising = merged.iter().take(SKIPS).filter(|guess| guess.cost <= limit);
        for guess in promising {
            let choice = guess.choice;
            let Kind::Merge(index) = choice.kind else { continue };
            let bits = self.skip_flag_bits(x, y, true) + self.counted(|estimate| merge_idx(estimate, index));
            let predicted = Rc::new(self.predict_inter(pu, &choice.motion));
            let cost = self.squared_error(pu, &predicted) + self.lambda * bits;
            prediction.get_or_insert_with(|| Rc::clone(&predicted));
            if best.as_ref().is_none_or(|best| cost < best.cost) {
                best = Some(Candidate {
                    cost,
                    part: PartMode::Whole,
                    choices: vec![Choice {
                        kind: Kind::Skip(index),
                        ..choice
                    }],
                    residual: None,
                    prediction: predicted,
                });
            }
        }
        let mut look = InterLook {
            place,
            best: best.expect("a merge candidate exists"),
            guess: merged[0].cost,
            left: Vec::new(),
            hints: [None; 2],
            is_settled: false,
        };
        if look.best.cost < self.lambda * self.effort.skip_bits {
            look.is_settled = true;
            return look;
        }
        let depth = CTB_LOG2 - log2;
        look.hints = depth.checked_sub(1).map_or([None; 2], |above| self.hints[above]);
        let searched = self.searched(pu, log2, &merge, &mut look.hints, true);
        self.hints[depth] = look.hints;
        look.guess = look.guess.min(searched.cost);
        let limit = look.guess * self.effort.second_chance;
        let merged = merged[0];
        if merged.cost <= searched.cost {
            // nothing new moves here, so the block may well be skipped, which saves looking at its quarters
            self.try_whole(
                &mut look,
                merged.choice,
                prediction.expect("the best merge candidate was tried"),
            );
            look.is_settled =
                look.is_skipped() && look.best.cost < self.lambda * self.effort.settled_bits * (1 << (2 * log2)) as f64;
        } else if merged.cost <= limit {
            look.left.push(merged.choice);
        }
        if searched.cost <= limit {
            look.left.push(searched.choice);
        }
        look
    }

    fn try_whole(&self, look: &mut InterLook<S>, choice: Choice, prediction: Rc<Prediction<S>>) {
        let candidate = self.with_residual(look.place, PartMode::Whole, vec![choice], prediction);
        if candidate.cost < look.best.cost {
            look.best = candidate;
        }
    }

    /// Finds the best inter prediction of a block that was looked at, and leaves it in the picture with its residual. `quarters` are the motions
    /// in the quarters of the block when it was split.
    pub fn code_inter(
        &mut self,
        mut look: InterLook<S>,
        quarters: Option<[Option<Motion>; 4]>,
    ) -> (f64, CuData, Rc<Prediction<S>>) {
        for choice in std::mem::take(&mut look.left) {
            let (x, y, log2) = look.place;
            let prediction = self.predict_inter(Pu::square(x, y, 1 << log2), &choice.motion);
            self.try_whole(&mut look, choice, Rc::new(prediction));
        }
        if self.effort.has_parts && !look.is_settled && !look.is_skipped() {
            for part in [PartMode::Horizontal, PartMode::Vertical] {
                if quarters.is_none_or(|quarters| is_divided(&quarters, part))
                    && let Some(candidate) = self.partitioned(look.place, part, look.guess, look.hints)
                    && candidate.cost < look.best.cost
                {
                    look.best = candidate;
                }
            }
        }
        self.finish_inter(look.place, look.best)
    }

    /// The block in two parts, unless their guesses come to more than `limit`.
    fn partitioned(&mut self, place: Place, part: PartMode, limit: f64, hints: Hints) -> Option<Candidate<S>> {
        let (x, y, log2) = place;
        let size = 1 << log2;
        let units = Pu::split(Pu::square(x, y, size), part);
        self.set_cells(x, y, size, |cell| {
            cell.done = false;
            cell.inter = false;
        });
        let mut total = 0.0;
        let mut choices = Vec::with_capacity(units.len());
        for (index, &unit) in units.iter().enumerate() {
            // the second part may not be merged with the first one, that would be the block without parts
            let hidden = Hidden {
                a1: index == 1 && part == PartMode::Vertical,
                b1: index == 1 && part == PartMode::Horizontal,
            };
            let merge = self.merge_candidates(unit, hidden);
            let merged = self.merged(&merge).into_iter().map(|choice| self.guess(unit, choice));
            let merged = cheapest(merged).expect("a merge candidate exists");
            let searched = self.searched(unit, log2, &merge, &mut hints.clone(), false);
            let Guess { choice, cost } = if merged.cost < searched.cost { merged } else { searched };
            total += cost;
            self.set_rect(unit, |cell| {
                cell.done = true;
                cell.inter = true;
                cell.motion = choice.motion;
            });
            choices.push(choice);
        }
        self.set_cells(x, y, size, |cell| {
            cell.done = false;
            cell.inter = false;
        });
        if total > limit {
            return None;
        }
        let prediction = self.assembled(log2, &units, &choices);
        Some(self.with_residual(place, part, choices, Rc::new(prediction)))
    }
}

/// Nearly the prediction from one list, which is written into `room` when it is not in the reference as it is.
fn near<'a, S: Pixel>(plane: &'a RefPlane<S>, pu: Pu, vector: Mv, room: &'a mut [S]) -> Samples<'a, S> {
    let (one, other) = plane.near_quarter(pu.x as i32, pu.y as i32, vector);
    let one = (one, plane.stride);
    let Some(other) = other else { return one };
    kernels::mean(one, (other, plane.stride), (pu.w, pu.h), room);
    (room, pu.w)
}

fn cheapest(guesses: impl IntoIterator<Item = Guess>) -> Option<Guess> {
    guesses.into_iter().min_by(|one, other| one.cost.total_cmp(&other.cost))
}
