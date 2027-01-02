//! One coded channel: its exponents, how many bits each line has, and the lines.
#![expect(
    clippy::indexing_slicing,
    reason = "blocks and lines are below the lengths of the arrays"
)]

use alloc::boxed::Box;

use super::{
    Fault,
    allocation::{BANDS, Demand, LINES, Model, allocate},
    header::MOST_BLOCKS,
    lines::{Codes, Hybrid, MOST_SHIFT, SCALES, read_hybrid},
    noise::Noise,
    plan::Strategy,
    tables::{FINE_QUANTIZERS, QUANTIZERS},
};
use crate::bits::BitReader;

/// One of the coded channels, among them the joint one.
#[derive(Debug, Clone)]
pub(super) struct Coded {
    pub(super) exponents: [u8; LINES],
    pub(super) quantizers: [u8; LINES],
    pub(super) demand: Demand,
    pub(super) fine_offset: i32,
    /// Corrections of the mask, when there are any.
    pub(super) corrections: Option<[i16; BANDS]>,
    /// Something changed on which the quantizers depend.
    pub(super) is_stale: bool,
    pub(super) has_exponents: bool,
    /// Values with the adaptive hybrid transform, for the whole frame.
    hybrid: Option<Box<Hybrid>>,
    /// Values of the block.
    pub(super) values: [f32; LINES],
}

impl Default for Coded {
    fn default() -> Self {
        Self {
            exponents: [0; LINES],
            quantizers: [0; LINES],
            demand: Demand {
                start: 0,
                end: 0,
                fast_gain: 0,
                noise_offset: 0,
                leaks: [0; 2],
            },
            fine_offset: 0,
            corrections: None,
            is_stale: true,
            has_exponents: false,
            hybrid: None,
            values: [0.0; LINES],
        }
    }
}

impl Coded {
    pub(super) fn read_exponents(
        &mut self,
        strategy: Strategy,
        is_joint: bool,
        reader: &mut BitReader<'_>,
    ) -> Result<(), Fault> {
        const WRONG: Fault = Fault::Damaged("an exponent is out of range");
        const HIGHEST_CODE: u8 = 5 * 5 * 5;
        let Demand { start, end, .. } = self.demand;
        let step = strategy.lines();
        let mut exponent = reader.bits(4) as i8;
        let (mut line, groups) = if is_joint {
            exponent *= 2;
            (start, (end - start) / (3 * step))
        } else {
            self.exponents[0] = exponent.cast_unsigned();
            (1, (end - 1).div_ceil(3 * step))
        };
        for _ in 0..groups {
            let code = reader.bits(7) as u8;
            if code >= HIGHEST_CODE {
                return Err(WRONG);
            }
            for change in [code / 25, code / 5 % 5, code % 5] {
                exponent += change.cast_signed() - 2;
                let value = u8::try_from(exponent).ok().filter(|&value| value <= MOST_SHIFT);
                let value = value.ok_or(WRONG)?;
                let next = (line + step).min(LINES);
                self.exponents[line..next].fill(value);
                line = next;
            }
        }
        self.is_stale = true;
        self.has_exponents = true;
        Ok(())
    }

    pub(super) fn share_bits(&mut self, model: &Model, is_silent: bool, is_hybrid: bool) {
        if is_silent {
            self.quantizers = [0; LINES];
            self.is_stale = true;
        } else if self.is_stale {
            let table = if is_hybrid { &FINE_QUANTIZERS } else { &QUANTIZERS };
            allocate(
                model,
                &self.demand,
                &self.exponents,
                self.corrections.as_ref(),
                table,
                &mut self.quantizers,
            );
            self.is_stale = false;
        }
    }

    pub(super) fn read_values(
        &mut self,
        codes: &mut Codes,
        is_hybrid: bool,
        block: usize,
        reader: &mut BitReader<'_>,
    ) -> Result<(), Fault> {
        let lines = self.demand.start..self.demand.end;
        self.values = [0.0; LINES];
        if is_hybrid && block == 0 {
            let values = self.hybrid.get_or_insert_with(|| Box::new([[0.0; MOST_BLOCKS]; LINES]));
            read_hybrid(reader, &self.quantizers, lines.clone(), values)?;
        }
        let exponents = &self.exponents[lines.clone()];
        let values = &mut self.values[lines.clone()];
        if is_hybrid && let Some(hybrid) = &self.hybrid {
            for ((value, exponent), blocks) in values.iter_mut().zip(exponents).zip(&hybrid[lines]) {
                *value = blocks[block] * SCALES[usize::from(*exponent)];
            }
            return Ok(());
        }
        // Copies stay in registers.
        let (mut own_reader, mut own_codes) = (*reader, *codes);
        for ((value, exponent), quantizer) in values.iter_mut().zip(exponents).zip(&self.quantizers[lines]) {
            *value = own_codes.value(&mut own_reader, *quantizer)? * SCALES[usize::from(*exponent)];
        }
        (*reader, *codes) = (own_reader, own_codes);
        Ok(())
    }

    pub(super) fn fill_with_noise(&mut self, noise: &mut Noise) {
        for line in self.demand.start..self.demand.end {
            if self.quantizers[line] == 0 {
                self.values[line] = noise.value() * SCALES[usize::from(self.exponents[line])];
            }
        }
    }
}
