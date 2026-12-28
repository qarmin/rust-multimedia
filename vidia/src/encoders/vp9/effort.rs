//! How much is tried for every block. Less of it takes less time and more bits.

use crate::encoders::common::Speed;

#[derive(Debug, Clone, Copy)]
pub struct Effort {
    /// Ways to predict from other frames that are looked at closely, of those that a simple measure puts first.
    pub inter_candidates: usize,
    /// The same for the modes that predict from the samples around a block.
    pub intra_candidates: usize,
    /// How many sizes below the largest transform are tried.
    pub smaller_transforms: usize,
    /// Whether the filters for parts of samples are tried, not only the usual one.
    pub has_filters: bool,
    /// Whether squares are cut into two halves.
    pub has_halves: bool,
    /// Rounds in which the vectors of two frames are improved together.
    pub pair_rounds: usize,
    /// A square that costs no more bits than that is not divided.
    pub cheap_bits: f32,
}

impl Effort {
    pub const fn of(speed: Speed) -> Self {
        match speed {
            Speed::Slow => Self {
                inter_candidates: 2,
                intra_candidates: 3,
                smaller_transforms: 2,
                has_filters: true,
                has_halves: true,
                pair_rounds: 2,
                cheap_bits: 0.0,
            },
            Speed::Balanced => Self {
                inter_candidates: 1,
                intra_candidates: 2,
                smaller_transforms: 1,
                has_filters: true,
                has_halves: true,
                pair_rounds: 1,
                cheap_bits: 20.0,
            },
            Speed::Fast => Self {
                inter_candidates: 1,
                intra_candidates: 1,
                smaller_transforms: 0,
                has_filters: false,
                has_halves: false,
                pair_rounds: 0,
                cheap_bits: 60.0,
            },
        }
    }

    /// Whether a block that costs this much, where a bit costs `lambda`, is good enough as a whole.
    pub fn is_cheap(&self, cost: f32, lambda: f32) -> bool {
        cost < self.cheap_bits * lambda
    }
}
