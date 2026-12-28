//! Spectral extension: high lines are copies of low ones, mixed with noise and brought to the levels that the frame tells (clause E.2.6).
#![expect(clippy::indexing_slicing, reason = "bands end below line 253 and are at most 17")]

use super::{Fault, allocation::LINES, noise::Noise};
use crate::bits::BitReader;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

const PARTS: usize = 17;
const PART_LINES: usize = 12;
const FIRST_LINE: usize = 25;

const fn line_of(part: usize) -> usize {
    FIRST_LINE + part * PART_LINES
}

/// Which lines are copied, the same for all channels.
#[derive(Debug, Clone)]
pub(super) struct Extension {
    copied_from: usize,
    first_part: usize,
    end_part: usize,
    /// Parts that belong to the band of the one before.
    is_joined: [bool; PARTS],
    /// Code of the first part, on which the end of joined channels depends.
    pub(super) start_code: usize,
}

impl Default for Extension {
    fn default() -> Self {
        const USUAL: [usize; 5] = [8, 10, 12, 14, 16];
        Self {
            copied_from: 0,
            first_part: 0,
            end_part: 0,
            is_joined: core::array::from_fn(|part| USUAL.contains(&part)),
            start_code: 0,
        }
    }
}

impl Extension {
    pub(super) fn read(&mut self, reader: &mut BitReader<'_>) -> Result<(), Fault> {
        self.copied_from = reader.bits(2) as usize;
        self.start_code = reader.bits(3) as usize;
        let end = reader.bits(3) as usize;
        self.first_part = if self.start_code < 6 {
            self.start_code + 2
        } else {
            self.start_code * 2 - 3
        };
        self.end_part = if end < 3 { end + 5 } else { end * 2 + 3 };
        if self.first_part >= self.end_part || self.copied_from >= self.first_part {
            return Err(Fault::Damaged("the high lines end before they begin"));
        }
        if reader.bit() {
            for is_joined in &mut self.is_joined[self.first_part + 1..self.end_part] {
                *is_joined = reader.bit();
            }
        }
        Ok(())
    }

    /// First line that is a copy.
    pub(super) const fn start(&self) -> usize {
        line_of(self.first_part)
    }

    /// Lines of each band.
    fn bands(&self) -> impl Iterator<Item = core::ops::Range<usize>> {
        let mut part = self.first_part;
        core::iter::from_fn(move || {
            let first = part;
            if first >= self.end_part {
                return None;
            }
            part += 1;
            while part < self.end_part && self.is_joined[part] {
                part += 1;
            }
            Some(line_of(first)..line_of(part))
        })
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Level {
    copy: f32,
    noise: f32,
}

/// The levels of one channel.
#[derive(Debug, Clone, Default)]
pub(super) struct Levels([Level; PARTS]);

impl Levels {
    pub(super) fn read(&mut self, reader: &mut BitReader<'_>, extension: &Extension) {
        /// The part of the format behind the point.
        const HEADROOM: f32 = 32.0;
        let offset = reader.bits(5) as f32 / 32.0;
        let range = reader.bits(2) as i32 * 3;
        let end = line_of(extension.end_part) as f32;
        for (lines, level) in extension.bands().zip(&mut self.0) {
            let shift = reader.bits(4) as i32;
            let value = reader.bits(2) as f32;
            let value = if shift == 15 { value / 4.0 } else { (value + 4.0) / 8.0 };
            let level_of_band = value * HEADROOM * 0.5_f32.powi(shift + range);
            let middle = (lines.start + lines.end) as f32 / 2.0;
            let noise = (middle / end - offset).clamp(0.0, 1.0);
            *level = Level {
                copy: level_of_band * (1.0 - noise).sqrt(),
                noise: level_of_band * noise.sqrt(),
            };
        }
    }
}

/// Fills the high lines of a channel. `notch` is the code of a filter for the edges between copies.
pub(super) fn extend(
    lines: &mut [f32; LINES],
    extension: &Extension,
    levels: &Levels,
    notch: Option<u8>,
    noise: &mut Noise,
) {
    let source = line_of(extension.copied_from)..extension.start();
    let mut from = source.start;
    let mut energies = [0.0; PARTS];
    let mut edges = [false; PARTS];
    for (place, band) in extension.bands().enumerate() {
        edges[place] = place == 0;
        if from + band.len() > source.end {
            from = source.start;
            edges[place] = true;
        }
        let mut energy = 0.0;
        let len = band.len();
        for line in band {
            if from == source.end {
                from = source.start;
            }
            lines[line] = lines[from];
            energy += lines[line] * lines[line];
            from += 1;
        }
        energies[place] = (energy / len as f32).sqrt();
    }
    if let Some(notch) = notch {
        for (_, band) in extension.bands().enumerate().filter(|(place, _)| edges[*place]) {
            for (distance, line) in [2, 1, 0, 1, 2].into_iter().zip(band.start - 2..) {
                // Table E.2.12, which has the deepest point in the middle.
                let steps = i32::from(notch + 1) * (3 - distance);
                lines[line] *= 2_f32.powf(-steps as f32 / 15.0);
            }
        }
    }
    for (place, band) in extension.bands().enumerate() {
        let Level { copy, noise: share } = levels.0[place];
        let share = share * energies[place];
        for value in &mut lines[band] {
            *value = *value * copy + noise.with_unit_power() * share;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_start_again_when_a_band_does_not_fit() {
        let extension = Extension {
            copied_from: 0,
            first_part: 2,
            end_part: 5,
            ..Extension::default()
        };
        let mut lines = [0.0; LINES];
        for (line, value) in lines.iter_mut().enumerate().take(extension.start()) {
            *value = line as f32;
        }
        let levels = Levels([Level { copy: 1.0, noise: 0.0 }; PARTS]);
        extend(&mut lines, &extension, &levels, None, &mut Noise::new(0));
        assert_eq!([lines[49], lines[60], lines[61], lines[72]], [25.0, 36.0, 37.0, 48.0]);
        assert_eq!([lines[73], lines[84], lines[85]], [25.0, 36.0, 0.0]);
    }
}
