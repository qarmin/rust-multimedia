//! What a macroblock is coded as: the choice with the smallest sum of squared error and weighted bits.

mod both;
mod inter;
mod intra;
mod residual;

use residual::AllPrices;

use super::{
    cabac::Contexts,
    effort::Effort,
    levels::Quantiser,
    picture::{Border, CHROMA_MB, MB, Samples},
    reference::{Movement, Stored},
    syntax::{Macroblock, Setting},
    transform::chroma_qp,
};

/// Squared error that one bit is worth at the quantiser 12, doubling every 3 steps.
const BIT_WORTH: f32 = 0.6;
/// The same for the search, where differences are not squared.
const MOTION_BIT_WORTH: f32 = 0.17;
const WORTH_QP: i32 = 12;
/// Takes away all doubt when tests ask for a choice.
const STRONG_BIAS: f32 = 1e9;

/// Choices that tests ask for to reach the syntax behind them.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Habits {
    pub(super) large_transform: bool,
    pub(super) far_reference: bool,
}

/// Samples around a macroblock before the loop filter.
pub(super) struct Borders {
    pub(super) luma: Border<MB>,
    pub(super) top_right: Option<[u8; 8]>,
    pub(super) chroma: [Border<CHROMA_MB>; 2],
}

pub(super) struct Choice {
    pub(super) mb: Macroblock,
    /// What a decoder shows for it before the loop filter.
    pub(super) samples: Samples,
}

/// Everything that a decision depends on.
pub(super) struct Input<'a> {
    pub(super) setting: Setting<'a>,
    pub(super) mbx: usize,
    pub(super) mby: usize,
    pub(super) source: Samples,
    /// Position among the pictures as they are shown.
    pub(super) number: i64,
    pub(super) lists: [&'a [Stored]; 2],
    /// Quadrants that hardly move in the first picture of the second list.
    pub(super) resting: [bool; 4],
    pub(super) border: Borders,
    /// Movement at this place and next to it in another picture.
    pub(super) movements: [Option<Movement>; 5],
    pub(super) contexts: &'a Contexts,
    pub(super) qp: i32,
    pub(super) large_transform: bool,
    pub(super) habits: Habits,
    pub(super) effort: Effort,
}

struct Decision<'a> {
    input: Input<'a>,
    /// Squared error that one bit is worth, and difference in the search.
    bit: f32,
    motion_bit: u32,
    quantiser: &'static Quantiser,
    chroma_quantiser: &'static Quantiser,
    prices: AllPrices<'a>,
}

impl<'a> std::ops::Deref for Decision<'a> {
    type Target = Input<'a>;

    fn deref(&self) -> &Input<'a> {
        &self.input
    }
}

/// Squared error that one bit is worth.
pub(super) fn bit_worth(qp: i32) -> f32 {
    BIT_WORTH * ((qp - WORTH_QP) as f32 / 3.0).exp2()
}

pub(super) fn decide(input: Input) -> Choice {
    let bit = bit_worth(input.qp);
    let motion_bit = (MOTION_BIT_WORTH * ((input.qp as f32) / 6.0).exp2()).round().max(1.0) as u32;
    let decision = Decision {
        bit,
        motion_bit,
        quantiser: Quantiser::of(input.qp),
        chroma_quantiser: Quantiser::of(chroma_qp(input.qp)),
        prices: AllPrices::new(input.contexts, bit),
        input,
    };
    if decision.setting.is_key() {
        decision.intra(f32::INFINITY).expect("no limit")
    } else if decision.setting.is_b() {
        decision.inter_b()
    } else {
        decision.inter()
    }
}
