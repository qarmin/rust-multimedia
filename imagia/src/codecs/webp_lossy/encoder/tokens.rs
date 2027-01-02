//! The tokens of a pass as the decisions that code them, and the probabilities fitted to them.

use crate::prelude::*;

use super::super::arithmetic_encoder::{ArithmeticEncoder, tree_decisions};
use super::super::common::*;

const PROBABILITY_SCALE: f64 = 256.0;
const UPDATE_FLAG_BITS: f64 = 8.0;
const PLANES: usize = 4;
const BANDS: usize = 8;
const CONTEXTS: usize = 3;
/// Decisions of the longest token.
const MAX_DECISIONS: usize = 7;
const TREE_PROBABILITIES: usize = NUM_DCT_TOKENS - 1;
const PROBABILITIES: usize = PLANES * BANDS * CONTEXTS * TREE_PROBABILITIES;
const FIXED_PROBABILITIES: usize = 256;
const ONE: u16 = 1 << 15;

/// The number of the first probability of a token tree.
#[inline(always)]
pub(super) fn tree_of(plane: usize, band: usize, context: usize) -> u16 {
    (((plane * BANDS + band) * CONTEXTS + context) * TREE_PROBABILITIES) as u16
}

#[derive(Clone, Copy, Default)]
struct Spelling {
    len: usize,
    decisions: [u16; MAX_DECISIONS],
}

/// Decisions of a pass in the order of the file: the number of their probability, in the trees of tokens or behind them a fixed one, with the outcome in the highest bit.
pub(super) struct Tape {
    decisions: Vec<u16>,
    /// Where the decisions of each macroblock end, and whether all its levels are zero.
    macroblocks: Vec<(usize, bool)>,
    /// How tokens are spelled from the root of the tree and after a zero, where no block can end.
    spellings: [[Spelling; NUM_DCT_TOKENS]; 2],
}

impl Tape {
    pub(super) fn new() -> Self {
        let spelled = |start: usize| {
            core::array::from_fn(|token| {
                let mut spelling = Spelling::default();
                if start == 0 || token as i8 != DCT_EOB {
                    for (bit, index) in tree_decisions(&DCT_TOKEN_TREE, token as i8, start) {
                        spelling.decisions[spelling.len] = index as u16 | if bit { ONE } else { 0 };
                        spelling.len += 1;
                    }
                }
                spelling
            })
        };
        Self {
            decisions: Vec::new(),
            macroblocks: Vec::new(),
            spellings: [spelled(0), spelled(2)],
        }
    }

    #[inline(always)]
    pub(super) fn token(&mut self, tree: u16, token: i8, after_zero: bool) {
        let spelling = &self.spellings[usize::from(after_zero)][token as usize];
        self.decisions
            .extend(spelling.decisions.iter().take(spelling.len).map(|decision| decision + tree));
    }

    #[inline(always)]
    pub(super) fn fixed(&mut self, bit: bool, probability: u8) {
        let number = PROBABILITIES as u16 + u16::from(probability);
        self.decisions.push(number | if bit { ONE } else { 0 });
    }

    pub(super) fn end_macroblock(&mut self, empty: bool) {
        self.macroblocks.push((self.decisions.len(), empty));
    }

    pub(super) fn empty_macroblocks(&self) -> usize {
        self.macroblocks.iter().filter(|macroblock| macroblock.1).count()
    }

    fn of_macroblock(&self, index: usize) -> &[u16] {
        let start = if index == 0 { 0 } else { self.macroblocks[index - 1].0 };
        &self.decisions[start..self.macroblocks[index].0]
    }

    pub(super) fn is_empty_macroblock(&self, index: usize) -> bool {
        self.macroblocks[index].1
    }

    /// Writes the tokens of a macroblock with the probabilities of [`numbered`].
    pub(super) fn write(&self, index: usize, probabilities: &[u8], encoder: &mut ArithmeticEncoder) {
        for decision in self.of_macroblock(index) {
            encoder.write_bool(decision & ONE != 0, probabilities[usize::from(decision & !ONE)]);
        }
    }

    fn bits(counts: [u32; 2], prob: u8) -> f64 {
        let p = f64::from(prob) / PROBABILITY_SCALE;
        -f64::from(counts[0]) * p.log2() - f64::from(counts[1]) * (1.0 - p).log2()
    }

    /// The probabilities worth sending for all macroblocks with levels: the default ones where the saving does not pay for the update.
    pub(super) fn fitted(&self) -> TokenProbTables {
        let mut counts = vec![[0_u32; 2]; PROBABILITIES + FIXED_PROBABILITIES];
        for index in (0..self.macroblocks.len()).filter(|&index| !self.is_empty_macroblock(index)) {
            for decision in self.of_macroblock(index) {
                counts[usize::from(decision & !ONE)][usize::from(decision & ONE != 0)] += 1;
            }
        }
        let mut counts = counts.into_iter();
        let mut probs = COEFF_PROBS;
        let all = probs.iter_mut().flatten().flatten().flatten();
        let updates = COEFF_UPDATE_PROBS.iter().flatten().flatten().flatten();
        for ((prob, &update), counts) in all.zip(updates).zip(&mut counts) {
            let total = counts[0] + counts[1];
            if total == 0 {
                continue;
            }
            let new = (f64::from(counts[0]) * PROBABILITY_SCALE / f64::from(total))
                .round()
                .clamp(1.0, 255.0) as u8;
            let update = f64::from(update) / PROBABILITY_SCALE;
            let flag_extra = update.log2() - (1.0 - update).log2();
            let saving = Self::bits(counts, *prob) - Self::bits(counts, new);
            if saving > UPDATE_FLAG_BITS + flag_extra {
                *prob = new;
            }
        }
        probs
    }
}

/// The probabilities by their numbers on a [`Tape`].
pub(super) fn numbered(probs: &TokenProbTables) -> Vec<u8> {
    let trees = probs.iter().flatten().flatten().flatten().copied();
    trees.chain(0..=u8::MAX).collect()
}
