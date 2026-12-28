//! Temporal noise shaping: filters that run over the lines of the spectrum.
#![expect(
    clippy::indexing_slicing,
    reason = "numbers of filters and coefficients are checked when they are read"
)]

use core::f32::consts::FRAC_PI_2;

use super::{
    Fault,
    bands::Bands,
    channel::{LINES, SHORT_LINES, SHORT_WINDOWS, Windows},
};
use crate::bits::BitReader;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

/// Of the type Main with long windows.
const MAX_ORDER: usize = 20;
/// Of AAC-LC with long windows; short ones may have 7.
const USUAL_ORDER: usize = 12;
/// More than allowed, but some encoders do not care.
const MAX_CODED_ORDER: usize = 31;
const MAX_FILTERS: usize = 3;

#[derive(Debug, Clone, Copy, Default)]
struct Filter {
    /// Bands that it covers.
    bands: usize,
    order: usize,
    runs_down: bool,
    factors: [f32; MAX_ORDER],
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Shaping {
    is_used: bool,
    /// For each window, from the end of the spectrum down.
    filters: [[Filter; MAX_FILTERS]; SHORT_WINDOWS],
}

impl Shaping {
    pub(super) fn read(reader: &mut BitReader<'_>, is_short: bool, most_order: usize) -> Result<Self, Fault> {
        let (windows, count_bits, len_bits, order_bits) = if is_short {
            (SHORT_WINDOWS, 1, 4, 3)
        } else {
            (1, 2, 6, 5)
        };
        let mut shaping = Self {
            is_used: true,
            ..Self::default()
        };
        for filters in &mut shaping.filters[..windows] {
            let count = reader.bits(count_bits) as usize;
            if count == 0 {
                continue;
            }
            let resolution = 3 + u32::from(reader.bit());
            for filter in &mut filters[..count] {
                filter.bands = reader.bits(len_bits) as usize;
                filter.order = reader.bits(order_bits) as usize;
                if filter.order == 0 {
                    continue;
                }
                filter.runs_down = reader.bit();
                let is_compressed = reader.bit();
                let coded = reader_coefficients(reader, filter.order, resolution, is_compressed);
                if filter.order > most_order.min(MAX_ORDER) {
                    return Err("a filter of a frame is longer than allowed");
                }
                filter.factors = prediction(&coded[..filter.order]);
            }
        }
        Ok(shaping)
    }

    pub(super) fn apply(&self, windows: &Windows, bands: &Bands, spectrum: &mut [f32; LINES]) {
        if !self.is_used {
            return;
        }
        let borders = windows.borders(bands);
        let last_band = windows
            .bands
            .min(usize::from(bands.shaped[usize::from(windows.is_short())]));
        let border = |band: usize| usize::from(borders[band.min(last_band)]);
        let lines = if windows.is_short() { SHORT_LINES } else { LINES };
        for (spectrum, filters) in spectrum.chunks_exact_mut(lines).zip(&self.filters) {
            let mut top = borders.len() - 1;
            for filter in filters {
                let bottom = top.saturating_sub(filter.bands);
                let part = &mut spectrum[border(bottom)..border(top)];
                top = bottom;
                let factors = &filter.factors[..filter.order];
                if factors.is_empty() {
                    continue;
                }
                if filter.runs_down {
                    run(factors, part.iter_mut().rev());
                } else {
                    run(factors, part.iter_mut());
                }
            }
        }
    }
}

fn reader_coefficients(
    reader: &mut BitReader<'_>,
    order: usize,
    resolution: u32,
    is_compressed: bool,
) -> [f32; MAX_CODED_ORDER] {
    let bits = resolution - u32::from(is_compressed);
    let steps = (1 << (resolution - 1)) as f32;
    let mut coefficients = [0.0; MAX_CODED_ORDER];
    for coefficient in &mut coefficients[..order] {
        let coded = reader.signed_bits(bits) as f32;
        let steps = if coded >= 0.0 { steps - 0.5 } else { steps + 0.5 };
        *coefficient = (coded / steps * FRAC_PI_2).sin();
    }
    coefficients
}

/// Turns reflection coefficients into those of the filter.
fn prediction(reflection: &[f32]) -> [f32; MAX_ORDER] {
    let mut factors = [0.0; MAX_ORDER];
    for (order, &coefficient) in reflection.iter().enumerate() {
        let before = factors;
        for index in 0..order {
            factors[index] += coefficient * before[order - 1 - index];
        }
        factors[order] = coefficient;
    }
    factors
}

fn run<'a>(factors: &[f32], lines: impl Iterator<Item = &'a mut f32>) {
    if factors.len() <= USUAL_ORDER {
        run_with::<USUAL_ORDER>(factors, lines);
    } else {
        run_with::<MAX_ORDER>(factors, lines);
    }
}

fn run_with<'a, const ORDER: usize>(factors: &[f32], lines: impl Iterator<Item = &'a mut f32>) {
    // The last results, the newest one first.
    let mut last = [0.0; ORDER];
    for line in lines {
        let sum: f32 = factors.iter().zip(&last).map(|(factor, last)| factor * last).sum();
        *line -= sum;
        last.copy_within(..ORDER - 1, 1);
        last[0] = *line;
    }
}
