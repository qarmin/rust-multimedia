//! How much is tried for every block. Less of it takes less time and more bits.

use crate::encoders::common::Speed;

#[derive(Debug, Clone, Copy)]
pub struct Effort {
    /// A skipped block that costs less than this many weighted bits is taken without a search.
    pub skip_bits: f64,
    /// A skipped block where searching found nothing better is not divided when it costs less than this many weighted bits for each sample.
    pub settled_bits: f64,
    /// A block is not divided when its prediction is no worse than what is always good enough times this.
    pub quiet: f64,
    /// Motions are coded with a residual when their guess is below the best one times this.
    pub second_chance: f64,
    /// Intra prediction is tried when a quick mode is no worse than the inter prediction times this.
    pub intra_chance: f32,
    /// Whether the second vector of two is searched again for the mean of both.
    pub refines_pairs: bool,
    /// Whether blocks with two motions are tried.
    pub has_parts: bool,
    /// Whether the smallest blocks may have an intra mode for each quarter in pictures of motion.
    pub has_intra_quarters: bool,
    /// Whether some groups are coded without B pictures as well, to see if this kind of video gains from them.
    pub tries_orders: bool,
    /// Such a trial is left out when the forecast for a group with them is below that for one without times this.
    pub order_doubt: f64,
}

impl Effort {
    pub const fn of(speed: Speed) -> Self {
        match speed {
            Speed::Slow => Self {
                skip_bits: 20.0,
                settled_bits: 0.3,
                quiet: 1.0,
                second_chance: 1.02,
                intra_chance: 2.6,
                refines_pairs: true,
                has_parts: true,
                has_intra_quarters: true,
                tries_orders: true,
                order_doubt: 0.0,
            },
            Speed::Balanced => Self {
                skip_bits: 40.0,
                settled_bits: 1.5,
                second_chance: 1.0,
                has_parts: false,
                order_doubt: 1.0,
                ..Self::of(Speed::Slow)
            },
            Speed::Fast => Self {
                skip_bits: 60.0,
                settled_bits: 2.0,
                quiet: 2.0,
                second_chance: 1.0,
                intra_chance: 2.0,
                refines_pairs: false,
                has_parts: false,
                has_intra_quarters: false,
                tries_orders: false,
                order_doubt: 0.0,
            },
        }
    }
}
