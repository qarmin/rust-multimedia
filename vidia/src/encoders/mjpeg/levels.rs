//! Levels of the coefficients: first the nearest ones, then those that are worth their bits.

use crate::encoders::{
    common::blocks::{Block, Event, LevelCoding, choose_levels},
    mjpeg::{
        END_OF_BLOCK, MAX_RUN, ZERO_RUN_16,
        blocks::{COEFFICIENTS, Coefficients},
        huffman::Prices,
        size_of,
        tables::ZIGZAG,
    },
};

/// Coefficients are counted in this part of a quantiser step while levels are chosen.
const PARTS: i32 = 64;
/// Less than a half: a level that is a little too small costs less than the bits it saves.
const FIRST_ROUNDING: f32 = 0.38;
/// What a bit is worth in squared error, in squares of the geometric mean of the steps.
const BIT_WORTH: f64 = 0.06;

pub struct Quantizer {
    /// By the place in the block.
    steps: [u16; COEFFICIENTS],
    /// Squared error that a bit is worth.
    bit_worth: f64,
}

impl Quantizer {
    pub fn new(steps: [u16; COEFFICIENTS]) -> Self {
        let sum: f64 = steps.iter().map(|&step| f64::from(step).ln()).sum();
        let bit_worth = BIT_WORTH * (2.0 * sum / COEFFICIENTS as f64).exp();
        Self { steps, bit_worth }
    }

    /// Levels rounded one by one.
    pub fn rounded(&self, coefficients: &Coefficients) -> Block {
        std::array::from_fn(|place| {
            let level = coefficients[place] / f32::from(self.steps[place]);
            let rounding = if place == 0 { 0.5 } else { FIRST_ROUNDING };
            (level.abs() + rounding).floor().copysign(level) as i32
        })
    }

    /// Levels with the best sum of error and bits, `prices` telling the length of the codes.
    pub fn chosen(&self, coefficients: &Coefficients, prices: &Prices) -> Block {
        let parts = std::array::from_fn(|place| {
            (coefficients[place] * PARTS as f32 / f32::from(self.steps[place])).round() as i32
        });
        let mut levels = choose_levels(
            &parts,
            &Coding {
                quantizer: self,
                prices,
            },
            self.bit_worth,
        );
        levels[0] = self.rounded_dc(coefficients);
        levels
    }

    fn rounded_dc(&self, coefficients: &Coefficients) -> i32 {
        (coefficients[0] / f32::from(self.steps[0])).round() as i32
    }
}

struct Coding<'a> {
    quantizer: &'a Quantizer,
    prices: &'a Prices,
}

impl LevelCoding for Coding<'_> {
    fn start(&self) -> usize {
        1
    }

    fn scan(&self) -> &[u8; COEFFICIENTS] {
        &ZIGZAG
    }

    fn nearest(&self, coefficient: i32) -> i32 {
        (coefficient.abs() + PARTS / 2) / PARTS * coefficient.signum()
    }

    fn rebuilt(&self, level: i32) -> i32 {
        level * PARTS
    }

    fn error_weight(&self, place: usize) -> f64 {
        (f64::from(self.quantizer.steps[place]) / f64::from(PARTS)).powi(2)
    }

    fn bits(&self, event: Event) -> u32 {
        let size = size_of(event.level);
        let zeros = (event.run / (MAX_RUN + 1)) as u32 * self.prices.of(ZERO_RUN_16);
        let code = self.prices.of(((event.run % (MAX_RUN + 1)) as u8) << 4 | size);
        let bits = zeros + code + u32::from(size);
        // an empty block has the end of the block as well, so only a level at the last place saves it
        if event.is_last && event.index == COEFFICIENTS - 1 {
            bits.saturating_sub(self.prices.of(END_OF_BLOCK))
        } else {
            bits
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::mjpeg::{
        huffman::{Symbols, Table},
        scaled,
        tables::QUANTIZATION,
    };

    #[test]
    fn small_levels_far_behind_are_left_out_and_large_ones_stay() {
        let steps = scaled(&QUANTIZATION, 50);
        let quantizer = Quantizer::new(steps);
        let mut symbols = Symbols::new();
        for _ in 0..1000 {
            symbols.push(Table::LumaAc, END_OF_BLOCK, (0, 0));
            symbols.push(Table::LumaAc, 0x02, (0, 2));
        }
        let prices = symbols.prices(Table::LumaAc);
        let mut coefficients = [0.0; COEFFICIENTS];
        let of_steps = |place: usize, count: f32| f32::from(steps[place]) * count;
        coefficients[0] = of_steps(0, -7.4);
        coefficients[1] = of_steps(1, 3.1);
        coefficients[2] = of_steps(2, 0.55);
        coefficients[63] = of_steps(63, 6.0);
        let levels = quantizer.chosen(&coefficients, &prices);
        assert_eq!((levels[0], levels[1], levels[2], levels[63]), (-7, 3, 0, 6));
        assert_eq!(quantizer.rounded(&coefficients)[2], 0);
    }
}
