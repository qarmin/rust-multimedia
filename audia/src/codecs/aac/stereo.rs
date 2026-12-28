//! Sound that is not coded as lines of its own: noise, and channels that depend on each other.
#![expect(
    clippy::indexing_slicing,
    reason = "numbers of bands were checked when they were read"
)]

use super::{
    Fault,
    bands::Bands,
    channel::{Band, Channel, Content, LINES, MAX_BANDS, Windows},
};
use crate::bits::BitReader;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

/// Makes the same noise whenever the same frame is decoded, so that a seek does not change the sound.
#[derive(Debug, Clone, Copy)]
pub(super) struct Noise {
    frame: u32,
}

impl Noise {
    pub(super) fn new(frame: &[u8]) -> Self {
        let start = frame.first_chunk().copied().map_or(1, u32::from_le_bytes);
        Self {
            frame: start ^ frame.len() as u32,
        }
    }

    /// Fills the bands of noise of a channel. Bands that are joined get the same noise as in the channel before it.
    pub(super) fn fill(self, channel: &mut Channel, number: usize, mask: &Mask, bands: &Bands) {
        let Channel {
            windows,
            bands: contents,
            spectrum,
            ..
        } = channel;
        for (index, lines) in windows.coded_bands(bands) {
            let band = contents[index];
            if band.content == Content::Noise {
                let number = number - usize::from(mask.is_joined[index]);
                let place = number * LINES + lines.start;
                let mut generator = Generator(self.frame.wrapping_add(place as u32));
                generator.fill(&mut spectrum[lines], band.factor);
            }
        }
    }
}

/// The linear generator of Numerical Recipes, whose high bits are good.
struct Generator(u32);

impl Generator {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0.cast_signed() as f32
    }

    /// Noise whose energy is the square of the factor.
    fn fill(&mut self, lines: &mut [f32], factor: f32) {
        // Seeds next to each other differ only in the low bits at first.
        self.next();
        self.next();
        lines.fill_with(|| self.next());
        let energy: f32 = lines.iter().map(|line| line * line).sum();
        let scale = factor / energy.sqrt().max(1.0);
        for line in lines {
            *line *= scale;
        }
    }
}

fn scale(from: &[f32], to: &mut [f32], factor: f32) {
    for (from, to) in from.iter().zip(to) {
        *to = from * factor;
    }
}

/// Which bands of a pair hold sum and difference.
#[derive(Debug)]
pub(super) struct Mask {
    is_joined: [bool; MAX_BANDS],
    /// Whether the bands are listed one by one.
    is_list: bool,
}

impl Default for Mask {
    fn default() -> Self {
        Self {
            is_joined: [false; MAX_BANDS],
            is_list: false,
        }
    }
}

impl Mask {
    pub(super) fn read(reader: &mut BitReader<'_>, windows: &Windows) -> Result<Self, Fault> {
        let mut mask = Self::default();
        match reader.bits(2) {
            0 => {}
            1 => {
                mask.is_list = true;
                mask.is_joined[..windows.band_count()].fill_with(|| reader.bit());
            }
            2 => mask.is_joined.fill(true),
            _ => return Err("the joined channels of a frame are of an unknown kind"),
        }
        Ok(mask)
    }

    /// `None` for a band with lines of its own.
    fn factor_of_left(&self, index: usize, band: Band) -> Option<f32> {
        let Content::Intensity { is_inverted } = band.content else {
            return None;
        };
        let is_inverted = is_inverted != (self.is_joined[index] && self.is_list);
        Some(if is_inverted { -band.factor } else { band.factor })
    }

    /// Makes only the bands anew that are copies of the left channel, when that one has changed.
    pub(super) fn renew_copies(&self, left: &Channel, right: &mut Channel, bands: &Bands) {
        for (index, lines) in right.windows.coded_bands(bands) {
            if let Some(factor) = self.factor_of_left(index, right.bands[index]) {
                scale(&left.spectrum[lines.clone()], &mut right.spectrum[lines], factor);
            }
        }
    }

    pub(super) fn apply(&self, left: &mut Channel, right: &mut Channel, bands: &Bands) {
        let (left_lines, right_lines): (&mut [f32; LINES], &mut [f32; LINES]) =
            (&mut left.spectrum, &mut right.spectrum);
        for (index, lines) in right.windows.coded_bands(bands) {
            let is_joined = self.is_joined[index];
            let band = right.bands[index];
            let (first, second) = (&mut left_lines[lines.clone()], &mut right_lines[lines]);
            if let Some(factor) = self.factor_of_left(index, band) {
                scale(first, second, factor);
            } else if is_joined && band.content != Content::Noise && left.bands[index].content != Content::Noise {
                for (first, second) in first.iter_mut().zip(second) {
                    (*first, *second) = (*first + *second, *first - *second);
                }
            }
        }
    }
}
