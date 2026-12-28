//! Adds predictions to the numbers that were read. Several passes follow each other, each with one source from which it predicts and a weight that adapts to every sample.

use alloc::vec::Vec;

use super::{Fault, logarithm};

const MAX_PASSES: usize = 16;
const MAX_DELAY: usize = 8;
const WEIGHT_BITS: u32 = 10;
/// The weight 1.
const LARGEST_WEIGHT: i32 = 1 << WEIGHT_BITS;

/// What a pass predicts a sample from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Term {
    /// The sample of the same channel that lies so far back.
    Delay(usize),
    /// The line through the last two samples.
    Line,
    /// Half of the way to that line.
    HalfLine,
    /// The last right sample for the left one, which then predicts the right one.
    LeftFirst,
    /// The last left sample for the right one, which then predicts the left one.
    RightFirst,
    /// The last sample of the other channel.
    Crossed,
}

#[derive(Debug, Clone, Copy)]
struct Pass<const N: usize> {
    term: Term,
    /// How far a weight moves with every sample.
    step: i32,
    weights: [i32; N],
    /// Samples before the block: in the order of time for [`Term::Delay`], the last one first for lines, one for each channel to be predicted from the other one.
    history: [[i32; N]; MAX_DELAY],
}

/// Passes in the order of the file, the last one is undone first.
#[derive(Debug, Default)]
pub(super) struct Prediction<const N: usize> {
    passes: Vec<Pass<N>>,
}

impl<const N: usize> Prediction<N> {
    pub(super) fn parse(terms: &[u8]) -> Result<Self, Fault> {
        const TERM: u8 = 0x1f;
        const STEP_AT: u32 = 5;
        if terms.len() > MAX_PASSES {
            return Err("a block has too many predictors");
        }
        let passes = terms.iter().map(|&byte| {
            let term = match byte & TERM {
                2 if N == 2 => Term::Crossed,
                3 if N == 2 => Term::RightFirst,
                4 if N == 2 => Term::LeftFirst,
                delay @ 6..=13 => Term::Delay(usize::from(delay) - 5),
                22 => Term::Line,
                23 => Term::HalfLine,
                _ => return Err("a block has an unknown predictor"),
            };
            Ok(Pass {
                term,
                step: i32::from(byte >> STEP_AT),
                weights: [0; N],
                history: [[0; N]; MAX_DELAY],
            })
        });
        Ok(Self {
            passes: passes.collect::<Result<_, _>>()?,
        })
    }

    pub(super) fn set_weights(&mut self, data: &[u8]) -> Result<(), Fault> {
        let weights = data.as_chunks::<N>().0;
        if weights.len() > self.passes.len() {
            return Err("a block has more weights than predictors");
        }
        for (pass, weights) in self.passes.iter_mut().zip(weights) {
            pass.weights = weights.map(|byte| {
                let weight = i32::from(byte.cast_signed()) * 8;
                // Weights up to 1024 were squeezed into 7 bits.
                if weight > 0 {
                    weight + ((weight + 64) >> 7)
                } else {
                    weight
                }
            });
        }
        Ok(())
    }

    /// Reads the samples before the block, given behind anything else that stands there.
    pub(super) fn set_history(&mut self, data: &[u8]) -> Result<(), Fault> {
        const WRONG: Fault = "a block has too few or too many earlier samples";
        let mut words = data.as_chunks().0.iter().map(|&word| {
            let logarithm = i16::from_le_bytes(word);
            logarithm::to_number(logarithm.into())
        });
        for pass in &mut self.passes {
            if words.len() == 0 {
                break;
            }
            let mut fill = |frames: &mut [[i32; N]]| {
                let samples = frames.as_flattened_mut();
                samples.iter_mut().try_for_each(|sample| {
                    *sample = words.next()?;
                    Some(())
                })
            };
            let count = match pass.term {
                Term::Delay(delay) => delay,
                Term::Line | Term::HalfLine => {
                    // Both of the first channel stand in front of those of the second one.
                    let mut pairs = [[0; 2]; N];
                    for sample in pairs.as_flattened_mut() {
                        *sample = words.next().ok_or(WRONG)?;
                    }
                    let [last, before, ..] = &mut pass.history;
                    *last = pairs.map(|[last, _]| last);
                    *before = pairs.map(|[_, before]| before);
                    continue;
                }
                Term::LeftFirst | Term::RightFirst | Term::Crossed => 1,
            };
            fill(pass.history.get_mut(..count).unwrap_or_default()).ok_or(WRONG)?;
        }
        if words.len() > 0 { Err(WRONG) } else { Ok(()) }
    }

    pub(super) fn undo(&self, frames: &mut [[i32; N]]) {
        for pass in self.passes.iter().rev() {
            pass.undo(frames);
        }
    }
}

impl<const N: usize> Pass<N> {
    fn undo(&self, frames: &mut [[i32; N]]) {
        match self.term {
            Term::Delay(1) => self.undo_delay::<1>(frames),
            Term::Delay(2) => self.undo_delay::<2>(frames),
            Term::Delay(3) => self.undo_delay::<3>(frames),
            Term::Delay(4) => self.undo_delay::<4>(frames),
            Term::Delay(5) => self.undo_delay::<5>(frames),
            Term::Delay(6) => self.undo_delay::<6>(frames),
            Term::Delay(7) => self.undo_delay::<7>(frames),
            Term::Delay(_) => self.undo_delay::<8>(frames),
            Term::Line => self.undo_line(frames, |last, before| last.wrapping_mul(2).wrapping_sub(before)),
            Term::HalfLine => self.undo_line(frames, |last, before| last.wrapping_add(last.wrapping_sub(before) >> 1)),
            Term::LeftFirst => self.undo_crossed(frames, |undo, [left, right], [last_right, _]| {
                *left = undo.left(*left, *last_right);
                *right = undo.right(*right, *left);
                *last_right = *right;
            }),
            Term::RightFirst => self.undo_crossed(frames, |undo, [left, right], [_, last_left]| {
                *right = undo.right(*right, *last_left);
                *left = undo.left(*left, *right);
                *last_left = *left;
            }),
            Term::Crossed => self.undo_crossed(frames, |undo, [left, right], [last_right, last_left]| {
                *left = undo.left(*left, *last_right);
                *right = undo.right(*right, *last_left);
                (*last_right, *last_left) = (*right, *left);
            }),
        }
    }

    fn undo_delay<const D: usize>(&self, frames: &mut [[i32; N]]) {
        let Some(&(mut history)) = self.history.first_chunk::<D>() else {
            return;
        };
        let (step, mut weights) = (self.step, self.weights);
        let mut undo = |frame: &mut [i32; N], source: &mut [i32; N]| {
            for ((sample, source), weight) in frame.iter_mut().zip(source).zip(&mut weights) {
                *sample = add_prediction(weight, step, *source, *sample);
                *source = *sample;
            }
        };
        let (groups, rest) = frames.as_chunks_mut::<D>();
        for group in groups {
            for (frame, source) in group.iter_mut().zip(&mut history) {
                undo(frame, source);
            }
        }
        for (frame, source) in rest.iter_mut().zip(&mut history) {
            undo(frame, source);
        }
    }

    #[inline(always)]
    fn undo_line(&self, frames: &mut [[i32; N]], extend: impl Fn(i32, i32) -> i32) {
        let [mut last, mut before, ..] = self.history;
        let (step, mut weights) = (self.step, self.weights);
        for frame in frames {
            let state = last.iter_mut().zip(&mut before).zip(&mut weights);
            for (sample, ((last, before), weight)) in frame.iter_mut().zip(state) {
                let source = extend(*last, *before);
                *sample = add_prediction(weight, step, source, *sample);
                (*last, *before) = (*sample, *last);
            }
        }
    }

    #[inline(always)]
    fn undo_crossed(&self, frames: &mut [[i32; N]], undo: impl Fn(&mut CrossedWeights, &mut [i32; 2], &mut [i32; 2])) {
        let ([left, right], [mut history, ..]) = (self.weights.as_slice(), self.history) else {
            return;
        };
        let mut weights = CrossedWeights {
            step: self.step,
            left: *left,
            right: *right,
        };
        let Some(history) = history.first_chunk_mut::<2>() else {
            return;
        };
        for frame in frames {
            if let Some(frame) = frame.first_chunk_mut::<2>() {
                undo(&mut weights, frame, history);
            }
        }
    }
}

/// The weights of predictors from the other channel never get larger than 1.
struct CrossedWeights {
    step: i32,
    left: i32,
    right: i32,
}

impl CrossedWeights {
    #[inline(always)]
    fn left(&mut self, sample: i32, source: i32) -> i32 {
        let sample = add_prediction(&mut self.left, self.step, source, sample);
        self.left = self.left.clamp(-LARGEST_WEIGHT, LARGEST_WEIGHT);
        sample
    }

    #[inline(always)]
    fn right(&mut self, sample: i32, source: i32) -> i32 {
        let sample = add_prediction(&mut self.right, self.step, source, sample);
        self.right = self.right.clamp(-LARGEST_WEIGHT, LARGEST_WEIGHT);
        sample
    }
}

/// Adds the weighted source to what was left over, and moves the weight towards the right sign.
#[inline(always)]
fn add_prediction(weight: &mut i32, step: i32, source: i32, left_over: i32) -> i32 {
    const HALF: i64 = 1 << (WEIGHT_BITS - 1);
    let prediction = (i64::from(*weight) * i64::from(source) + HALF) >> WEIGHT_BITS;
    if source != 0 && left_over != 0 {
        let sign = (source ^ left_over) >> (i32::BITS - 1);
        *weight = weight.wrapping_add((step ^ sign) - sign);
    }
    left_over.wrapping_add(prediction as i32)
}
