//! How much is tried for every block. Less of it takes less time and more bits.

use super::intra::{DC, HORIZONTAL, MODES, PAETH, SMOOTH, VERTICAL};
use crate::encoders::common::Speed;

pub const ALL_MODES: [u8; MODES as usize] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
const SIMPLE_MODES: [u8; 5] = [DC, VERTICAL, HORIZONTAL, SMOOTH, PAETH];

#[derive(Debug, Clone, Copy)]
pub struct Effort {
    /// Ways to predict from other pictures that are looked at closely, of those that a simple measure puts first.
    pub inter_candidates: usize,
    /// The same for the ways to predict from the samples around a block.
    pub intra_candidates: usize,
    /// Modes of prediction from the samples around a block that are tried in pictures with references.
    pub intra_modes: &'static [u8],
    /// Only other pictures are looked at where their difference is below this share of that of the mean of the samples around a block.
    pub sure_share: f32,
    /// Whether the directions between the main ones are tried.
    pub has_turns: bool,
    /// Whether the filters for parts of samples are tried, not only the usual one.
    pub has_filters: bool,
    /// Whether parts of samples are guessed from the differences of whole ones and the vector of a larger block, instead of looking all around.
    pub guesses_parts: bool,
    /// Steps of the search in whole samples around the vector of a larger block, from large to small.
    pub near_steps: &'static [i32],
    /// Whether vectors are compared by averages of samples half way between those of a picture, which are nearly the prediction.
    pub has_between: bool,
    /// Types of transform that are tried for blocks predicted from other pictures.
    pub inter_kinds: usize,
    /// Types of transform that are looked at closely, of those that gather the residual best.
    pub close_kinds: usize,
    /// Whether smaller transforms than the block are tried.
    pub has_divided: bool,
    /// Whether squares are cut into two halves.
    pub has_halves: bool,
    /// Rounds in which the vectors of two pictures are improved together.
    pub pair_rounds: usize,
    /// A square that costs no more bits than that is not divided.
    pub cheap_bits: f32,
    /// The same for one that could only be divided into the smallest blocks.
    pub cheap_small_bits: f32,
    /// Whether pictures with references may have palettes.
    pub has_later_palettes: bool,
    /// Whether the filters are chosen by a part of the samples.
    pub samples_filters: bool,
    /// Every how many-th primary and secondary strength of CDEF is tried.
    pub cdef_steps: (usize, usize),
}

impl Effort {
    pub const fn of(speed: Speed) -> Self {
        match speed {
            Speed::Slow => Self {
                inter_candidates: 2,
                intra_candidates: 3,
                intra_modes: &ALL_MODES,
                sure_share: 0.0,
                has_turns: true,
                has_filters: true,
                guesses_parts: false,
                near_steps: &[4, 2, 1],
                has_between: false,
                inter_kinds: 5,
                close_kinds: 3,
                has_divided: true,
                has_halves: true,
                pair_rounds: 2,
                cheap_bits: 0.0,
                cheap_small_bits: 0.0,
                has_later_palettes: true,
                samples_filters: false,
                cdef_steps: (1, 1),
            },
            Speed::Balanced => Self {
                inter_candidates: 1,
                intra_candidates: 2,
                intra_modes: &ALL_MODES,
                sure_share: 0.4,
                has_turns: true,
                has_filters: true,
                guesses_parts: true,
                near_steps: &[4, 2, 1],
                has_between: true,
                inter_kinds: 5,
                close_kinds: 2,
                has_divided: false,
                has_halves: true,
                pair_rounds: 1,
                cheap_bits: 20.0,
                cheap_small_bits: 20.0,
                has_later_palettes: true,
                samples_filters: true,
                cdef_steps: (2, 1),
            },
            Speed::Fast => Self {
                inter_candidates: 1,
                intra_candidates: 1,
                intra_modes: &SIMPLE_MODES,
                sure_share: 0.5,
                has_turns: false,
                has_filters: false,
                guesses_parts: true,
                near_steps: &[1],
                has_between: true,
                inter_kinds: 1,
                close_kinds: 1,
                has_divided: false,
                has_halves: false,
                pair_rounds: 0,
                cheap_bits: 100.0,
                cheap_small_bits: 150.0,
                has_later_palettes: false,
                samples_filters: true,
                cdef_steps: (2, 2),
            },
        }
    }
}
