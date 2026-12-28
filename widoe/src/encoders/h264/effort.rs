//! How much is tried for every macroblock. Less of it takes less time and more bits.

use crate::encoders::common::Speed;

#[derive(Debug, Clone, Copy)]
pub(super) struct Effort {
    /// A skipped macroblock that costs less than this many times the usual limit is taken without a search.
    pub(super) skip: f32,
    /// Pictures of a list that are searched.
    pub(super) references: usize,
    /// Divisions of a macroblock that are tried with their levels.
    pub(super) splits: usize,
    /// The parts of a division are searched further when their differences at whole samples are below those of the whole macroblock times this.
    pub(super) split_promise: f32,
    /// Divisions are tried when they look worse than the whole macroblock by less than this share.
    pub(super) split_slack: f32,
    /// The fractions of a vector into another picture are searched when it is worse than the best one by less than this factor.
    pub(super) reference_promise: f32,
    /// Whether the small transform is tried beside the large one.
    pub(super) has_both_transforms: bool,
    /// Whether the second best way to predict a whole macroblock of a B picture is tried too.
    pub(super) has_second: bool,
    /// The best prediction from the picture itself is taken for this many percent of its estimate, as small blocks are better than whole ones.
    pub(super) intra_percent: u32,
}

impl Effort {
    pub(super) const fn of(speed: Speed) -> Self {
        match speed {
            Speed::Slow => Self {
                skip: 1.0,
                references: usize::MAX,
                splits: 2,
                split_promise: 1.0,
                split_slack: 1.0 / 16.0,
                reference_promise: f32::INFINITY,
                has_both_transforms: true,
                has_second: true,
                intra_percent: 65,
            },
            Speed::Balanced => Self {
                skip: 2.0,
                splits: 1,
                split_promise: 0.93,
                split_slack: 0.0,
                reference_promise: 1.2,
                has_both_transforms: false,
                has_second: false,
                ..Self::of(Speed::Slow)
            },
            Speed::Fast => Self {
                skip: 4.0,
                references: 1,
                splits: 0,
                split_promise: 0.0,
                split_slack: 0.0,
                reference_promise: 0.0,
                has_both_transforms: false,
                has_second: false,
                intra_percent: 85,
            },
        }
    }
}
