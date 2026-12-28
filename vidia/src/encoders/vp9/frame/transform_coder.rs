//! One transform block: from its residual to levels and back, with the price of them.

use crate::encoders::vp9::{
    coef::{CoefficientPrices, Kind, MAX_COEFFICIENTS, Scale},
    forward::{energy_factor, forward},
    pixel::Pixel,
    probabilities::Probabilities,
    symbols::PRICE_UNIT,
    transform::{self, Extent, Output},
    types::TransformSize,
};

/// Added to the size of a coefficient in steps before the rest is cut off; the level below the result is tried as well.
const ROUNDING: f32 = 0.5;
/// Coefficients below this many steps are dropped.
const ONE_LIMIT: f32 = 0.6;
/// Price of a bit in the units of a squared error, as a share of the squared quantiser step.
const LAMBDA_SCALE: f32 = 0.0018;

/// Steps of the quantiser, of the first coefficient and of all others.
pub type Steps = [i32; 2];

/// What a transform block came to; its levels are still in the `TransformCoder`.
#[derive(Clone, Copy, Default)]
pub struct Coded {
    /// Levels up to the last one that is not zero.
    pub count: usize,
    pub extent: Extent,
    /// In `PRICE_UNIT`.
    pub price: u32,
    /// Sum of the squared errors.
    pub distortion: f32,
}

pub struct TransformCoder {
    steps: Steps,
    lambda: f32,
    prices: CoefficientPrices,
    coefficients: [f32; MAX_COEFFICIENTS],
    /// In the order of the scan.
    levels: [i32; MAX_COEFFICIENTS],
    /// What a decoder makes of the levels, row by row; all zero between blocks.
    values: [i32; MAX_COEFFICIENTS],
    classes: [u8; MAX_COEFFICIENTS],
}

/// Row by row, with the distance of the rows.
pub type Residual<'a> = (&'a [i16], usize);

impl TransformCoder {
    pub fn new(steps: Steps, probabilities: &Probabilities, more_bits: u32) -> Self {
        let step = steps[1] as f32;
        Self {
            steps,
            lambda: LAMBDA_SCALE * PRICE_UNIT as f32 * step * step,
            prices: CoefficientPrices::new(probabilities, more_bits),
            coefficients: [0.0; MAX_COEFFICIENTS],
            levels: [0; MAX_COEFFICIENTS],
            values: [0; MAX_COEFFICIENTS],
            classes: [0; MAX_COEFFICIENTS],
        }
    }

    /// Price of `PRICE_UNIT` in squared errors.
    pub const fn lambda(&self) -> f32 {
        self.lambda
    }

    pub const fn step(&self) -> f32 {
        self.steps[1] as f32
    }

    pub fn levels(&self, coded: &Coded) -> &[i32] {
        &self.levels[..coded.count]
    }

    /// What a decoder makes of a level.
    fn value(&self, place: usize, level: i32, size: TransformSize) -> i32 {
        let shift = u32::from(size == TransformSize::T32x32);
        let step = self.steps[usize::from(place > 0)];
        ((level.abs() * step) >> shift) * level.signum()
    }

    /// Chooses the levels for a residual whose squares sum up to `energy`; none if that is cheaper.
    pub fn code(&mut self, kind: Kind, residual: Residual<'_>, energy: f32, context: usize) -> Coded {
        let empty = Coded {
            price: self.prices.empty(kind, context),
            distortion: energy,
            ..Coded::default()
        };
        let side = 4 * kind.size.units();
        let halving = if kind.size == TransformSize::T32x32 { 2.0 } else { 1.0 };
        let inverse_steps = self.steps.map(|step| halving / step as f32);
        // no coefficient has more energy than all of them together
        let smallest = ONE_LIMIT / inverse_steps[0].max(inverse_steps[1]);
        if energy < smallest * smallest * energy_factor(kind.size) {
            return empty;
        }
        forward(
            kind.size,
            kind.transform,
            residual.0,
            residual.1,
            &mut self.coefficients,
        );
        let scan = kind.scan();
        let limits = inverse_steps.map(|inverse| ONE_LIMIT / inverse);
        let is_large = |place: u16| self.coefficients[usize::from(place)].abs() >= limits[usize::from(place > 0)];
        let is_any_large = self.coefficients[0].abs() >= limits[0]
            || self.coefficients[1..side * side]
                .iter()
                .fold(
                    0.0_f32,
                    |largest, &value| if value.abs() > largest { value.abs() } else { largest },
                )
                >= limits[1];
        if !is_any_large {
            return empty;
        }
        let Some(last) = scan.iter().rposition(|&place| is_large(place)) else {
            return empty;
        };
        let steps = self.steps.map(|step| step as f32 / halving);
        let scale = Scale {
            inverse_steps,
            energies: steps.map(|step| step * step * energy_factor(kind.size)),
            lambda: self.lambda,
            rounding: ROUNDING,
        };
        let chosen = self.prices.choose(
            kind,
            &self.coefficients,
            last,
            &scale,
            context,
            (&mut self.levels, &mut self.classes),
        );
        Coded {
            count: chosen.count,
            extent: Extent::default(),
            price: chosen.price,
            distortion: (energy - chosen.gain).max(0.0),
        }
    }

    /// Adds what a decoder makes of the coded levels to the prediction. Levels that decoders would not agree about get smaller first.
    pub fn reconstruct<S: Pixel>(&mut self, kind: Kind, coded: &mut Coded, output: Output<'_, S>) {
        if coded.count == 0 {
            return;
        }
        let side = 4 * kind.size.units();
        let scan = &kind.scan()[..coded.count];
        loop {
            let mut extent = Extent::default();
            for (&place, &level) in scan.iter().zip(&self.levels) {
                let place = usize::from(place);
                self.values[place] = self.value(place, level, kind.size);
                if level != 0 {
                    extent.rows = extent.rows.max(place / side + 1);
                    extent.columns = extent.columns.max(place % side + 1);
                }
            }
            coded.extent = extent;
            if transform::is_safe(&self.values[..side * side], kind.size, kind.transform, S::MORE_BITS) {
                break;
            }
            for level in &mut self.levels[..coded.count] {
                *level -= level.signum() * (level.abs() / 8).max(1);
            }
            let kept = self.levels[..coded.count].iter().rposition(|&level| level != 0);
            coded.count = kept.map_or(0, |last| last + 1);
        }
        transform::add_to(&mut self.values, kind.size, kind.transform, coded.extent, output);
    }
}
