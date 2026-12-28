//! The levels of the high bands: how a frame describes them for one or two channels (ISO/IEC 14496-3, 4.4.2.8 and 4.6.18.3.5).
#![expect(clippy::indexing_slicing, reason = "numbers of bands and envelopes are limited")]

use alloc::vec::Vec;

use super::{
    super::Fault,
    bands::{Bands, Header, MAX_ENVELOPE_BANDS, MAX_NOISE_BANDS},
    grid::{Grid, MAX_ENVELOPES},
    tables,
};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{bits::BitReader, huffman::Codebook, lazy::LazyLock};

pub(super) const VALUE_BITS: u32 = 7;
const MAX_NOISES: usize = 2;
const BAD_LEVELS: Fault = "the levels of high frequencies are out of range";
/// Everything is noise.
const MAX_NOISE: i32 = 31;
/// Reserved bits of one channel by which a repair marks its silent frames. Other decoders skip them.
pub(super) const MARK: u32 = 0xa;
pub(super) const MARK_BITS: u32 = 4;

/// Codes of differences to the last envelope and to the last band.
pub(super) struct Codes {
    time: Codebook<VALUE_BITS>,
    band: Codebook<VALUE_BITS>,
    /// Values that stand for no difference.
    zeros: [i32; 2],
}

impl Codes {
    pub(super) fn new(time: &[u16], band: &[u16]) -> Self {
        let middle = |codes: &[u16]| (codes.len() / 2) as i32;
        Self {
            time: Codebook::new(time),
            band: Codebook::new(band),
            zeros: [middle(time), middle(band)],
        }
    }

    pub(super) fn read(&self, reader: &mut BitReader<'_>, is_in_time: bool) -> i32 {
        reader.refill();
        if is_in_time {
            i32::from(self.time.read(reader)) - self.zeros[0]
        } else {
            i32::from(self.band.read(reader)) - self.zeros[1]
        }
    }
}

/// What the values of a channel stand for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Meaning {
    /// The level of one channel, or the mean of two.
    Level,
    /// How two channels differ.
    Balance,
}

/// The last envelope and level of noise of a channel.
#[cfg(feature = "repair")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Last {
    pub(super) meaning: Meaning,
    pub(super) is_coarse: bool,
    pub(super) is_fine: bool,
    pub(super) envelope: Vec<i32>,
    pub(super) noise: Vec<i32>,
}

#[cfg(feature = "repair")]
impl Last {
    pub(super) const CENTER: i32 = CENTER;
}

struct LevelCodes {
    /// For steps of 1.5 and of 3 dB.
    envelope: [Codes; 2],
    noise: Codes,
}

impl LevelCodes {
    fn get(meaning: Meaning) -> &'static Self {
        use tables::{
            F_BAL_15, F_BAL_30, F_ENV_15, F_ENV_30, T_BAL_15, T_BAL_30, T_ENV_15, T_ENV_30, T_NOISE, T_NOISE_BAL,
        };
        static CODES: LazyLock<[LevelCodes; 2]> = LazyLock::new(|| {
            [
                LevelCodes {
                    envelope: [Codes::new(&T_ENV_15, &F_ENV_15), Codes::new(&T_ENV_30, &F_ENV_30)],
                    noise: Codes::new(&T_NOISE, &F_ENV_30),
                },
                LevelCodes {
                    envelope: [Codes::new(&T_BAL_15, &F_BAL_15), Codes::new(&T_BAL_30, &F_BAL_30)],
                    noise: Codes::new(&T_NOISE_BAL, &F_BAL_30),
                },
            ]
        });
        &CODES[usize::from(meaning == Meaning::Balance)]
    }
}

/// Whether differences count from the last envelope, not from the last band.
#[derive(Debug, Clone, Copy, Default)]
struct Directions {
    envelopes: [bool; MAX_ENVELOPES],
    noises: [bool; MAX_NOISES],
}

impl Directions {
    fn read(reader: &mut BitReader<'_>, grid: &Grid) -> Self {
        let mut directions = Self::default();
        directions.envelopes[..grid.envelopes].fill_with(|| reader.bit());
        directions.noises[..grid.noises()].fill_with(|| reader.bit());
        directions
    }

    const fn needs_last_frame(self) -> bool {
        self.envelopes[0] || self.noises[0]
    }
}

/// What a frame says about one channel, and what the next one may refer to.
#[derive(Debug, Clone, Default)]
pub(super) struct Levels {
    pub(super) grid: Grid,
    is_coarse: bool,
    /// Whether the values are those of the second one of two joined channels.
    is_balance: bool,
    /// Whether something of the frame was told as a difference to the one before.
    pub(super) is_dependent: bool,
    /// Whether a repair wrote the frame, which can only guess the levels.
    pub(super) has_mark: bool,
    /// Values of the envelopes, behind those of the last one of the frame before.
    envelopes: [Row; MAX_ENVELOPES + 1],
    was_fine: bool,
    noises: [[i32; MAX_NOISE_BANDS]; MAX_NOISES + 1],
    /// Whether the values of the frame before are known.
    is_anchored: bool,
    /// Energies of the bands that are wanted.
    pub(super) energies: [Energies; MAX_ENVELOPES],
    /// Noise in relation to the rest.
    pub(super) noise_ratios: [[f32; MAX_NOISE_BANDS]; MAX_NOISES],
    /// How much of the tones is taken out before copying, in this frame and the one before.
    pub(super) whitening: [[u8; MAX_NOISE_BANDS]; 2],
    /// Bands of an envelope with many bands that have a tone of their own.
    pub(super) tones: Tones,
}

#[derive(Debug, Clone, Copy)]
struct Row([i32; MAX_ENVELOPE_BANDS]);

#[derive(Debug, Clone, Copy)]
pub(super) struct Energies(pub(super) [f32; MAX_ENVELOPE_BANDS]);

#[derive(Debug, Clone, Copy)]
pub(super) struct Tones(pub(super) [bool; MAX_ENVELOPE_BANDS]);

impl Default for Row {
    fn default() -> Self {
        Self([0; MAX_ENVELOPE_BANDS])
    }
}

impl Default for Energies {
    fn default() -> Self {
        Self([0.0; MAX_ENVELOPE_BANDS])
    }
}

impl Default for Tones {
    fn default() -> Self {
        Self([false; MAX_ENVELOPE_BANDS])
    }
}

impl Levels {
    pub(super) fn forget(&mut self) {
        self.is_anchored = false;
    }

    #[cfg(feature = "repair")]
    pub(super) fn last(&self, bands: &Bands) -> Last {
        let meaning = if self.is_balance {
            Meaning::Balance
        } else {
            Meaning::Level
        };
        Last {
            meaning,
            is_coarse: self.is_coarse,
            is_fine: self.was_fine,
            envelope: self.envelopes[0].0[..bands.envelope(self.was_fine).len() - 1].to_vec(),
            noise: self.noises[0][..bands.noise.len() - 1].to_vec(),
        }
    }

    fn read_grid(&mut self, reader: &mut BitReader<'_>, header: &Header) -> Result<(), Fault> {
        self.grid = Grid::read(reader)?;
        self.is_coarse = header.is_coarse && !self.grid.is_undivided;
        Ok(())
    }

    fn read_whitening(&mut self, reader: &mut BitReader<'_>, bands: &Bands) {
        self.whitening[1] = self.whitening[0];
        self.whitening[0][..bands.noise.len() - 1].fill_with(|| reader.bits(2) as u8);
    }

    /// Returns whether all values are in their range.
    fn read_envelopes(
        &mut self,
        reader: &mut BitReader<'_>,
        bands: &Bands,
        directions: Directions,
        meaning: Meaning,
    ) -> bool {
        const MAX_COARSE: i32 = 63;
        const MAX_FINE: i32 = 127;
        let codes = &LevelCodes::get(meaning).envelope[usize::from(self.is_coarse)];
        let step = if meaning == Meaning::Balance { 2 } else { 1 };
        let first_bits = 7 - u32::from(self.is_coarse) - u32::from(meaning == Meaning::Balance);
        let range = 0..=if self.is_coarse { MAX_COARSE } else { MAX_FINE };
        // An odd number of narrow bands leaves the first one alone.
        let is_odd = (bands.envelope(true).len() - 1) % 2;
        let mut was_fine = self.was_fine;
        let mut is_valid = true;
        for index in 0..self.grid.envelopes {
            let is_fine = self.grid.is_fine[index];
            let count = bands.envelope(is_fine).len() - 1;
            let (before, rest) = self.envelopes.split_at_mut(index + 1);
            let (last, row) = (&before[index].0, &mut rest[0].0);
            let is_in_time = directions.envelopes[index];
            for band in 0..count {
                let base = if is_in_time {
                    last[match (was_fine, is_fine) {
                        (false, true) => band.midpoint(is_odd),
                        (true, false) if band > 0 => 2 * band - is_odd,
                        _ => band,
                    }]
                } else if band == 0 {
                    row[0] = step * reader.bits(first_bits) as i32;
                    continue;
                } else {
                    row[band - 1]
                };
                row[band] = (base + step * codes.read(reader, is_in_time)).clamp(-MAX_FINE, 2 * MAX_FINE);
            }
            is_valid &= row[..count].iter().all(|value| range.contains(value));
            was_fine = is_fine;
        }
        is_valid
    }

    fn read_noises(
        &mut self,
        reader: &mut BitReader<'_>,
        bands: &Bands,
        directions: Directions,
        meaning: Meaning,
    ) -> bool {
        const FIRST_BITS: u32 = 5;
        let codes = &LevelCodes::get(meaning).noise;
        let step = if meaning == Meaning::Balance { 2 } else { 1 };
        let count = bands.noise.len() - 1;
        let mut is_valid = true;
        for index in 0..self.grid.noises() {
            let (before, rest) = self.noises.split_at_mut(index + 1);
            let (last, row) = (&before[index], &mut rest[0]);
            let is_in_time = directions.noises[index];
            for band in 0..count {
                let base = if is_in_time {
                    last[band]
                } else if band == 0 {
                    row[0] = step * reader.bits(FIRST_BITS) as i32;
                    continue;
                } else {
                    row[band - 1]
                };
                row[band] = (base + step * codes.read(reader, is_in_time)).clamp(-MAX_NOISE, 2 * MAX_NOISE);
            }
            is_valid &= row[..count].iter().all(|value| (0..=MAX_NOISE).contains(value));
        }
        is_valid
    }

    fn read_tones(&mut self, reader: &mut BitReader<'_>, bands: &Bands) {
        self.tones = Tones::default();
        if reader.bit() {
            self.tones.0[..bands.envelope(true).len() - 1].fill_with(|| reader.bit());
        }
    }

    /// Keeps what the next frame may refer to.
    fn keep_last(&mut self) {
        let count = self.grid.envelopes;
        self.envelopes[0] = self.envelopes[count];
        self.noises[0] = self.noises[self.grid.noises()];
        self.was_fine = self.grid.is_fine[count - 1];
    }

    /// Whether the values can be used: they do not depend on a frame that was lost.
    fn is_known(&mut self, directions: Directions) -> bool {
        self.is_dependent = directions.needs_last_frame();
        self.is_anchored |= !self.is_dependent;
        self.is_anchored
    }

    /// Exponents of the envelopes count half octaves.
    const fn steps(&self) -> i32 {
        if self.is_coarse { 2 } else { 1 }
    }

    fn find_energies(&mut self) {
        let steps = self.steps();
        for (energies, row) in self.energies.iter_mut().zip(&self.envelopes[1..]) {
            for (energy, value) in energies.0.iter_mut().zip(row.0) {
                *energy = half_octaves(12 + steps * value);
            }
        }
        for (ratios, row) in self.noise_ratios.iter_mut().zip(&self.noises[1..]) {
            for (ratio, value) in ratios.iter_mut().zip(row) {
                *ratio = half_octaves(2 * (6 - value));
            }
        }
    }
}

/// Powers of the square root of two.
fn half_octaves(exponent: i32) -> f32 {
    (f64::from(exponent) / 2.0).exp2() as f32
}

/// Of the balance, in steps of 3 dB.
const CENTER: i32 = 12;

/// Finds the energies of two channels whose mean and difference are known.
fn find_energies_of_pair(left: &mut Levels, right: &mut Levels) {
    let steps = left.steps();
    let split = |sum: i32, balance: i32| {
        let ratio = half_octaves(balance);
        let left = half_octaves(sum) / (1.0 + ratio);
        (left, left * ratio)
    };
    for index in 0..left.grid.envelopes {
        for band in 0..MAX_ENVELOPE_BANDS {
            let (sum, balance) = (left.envelopes[index + 1].0[band], right.envelopes[index + 1].0[band]);
            (left.energies[index].0[band], right.energies[index].0[band]) =
                split(14 + steps * sum, 2 * CENTER - steps * balance);
        }
    }
    for index in 0..left.grid.noises() {
        for band in 0..MAX_NOISE_BANDS {
            let (sum, balance) = (left.noises[index + 1][band], right.noises[index + 1][band]);
            (left.noise_ratios[index][band], right.noise_ratios[index][band]) =
                split(2 * (7 - sum), 2 * (CENTER - balance));
        }
    }
}

/// Reads the levels of one channel. Returns whether they can be used.
pub(super) fn read_single(
    reader: &mut BitReader<'_>,
    header: &Header,
    bands: &Bands,
    levels: &mut Levels,
) -> Result<bool, Fault> {
    levels.has_mark = reader.bit() && reader.bits(MARK_BITS) == u64::from(MARK);
    levels.read_grid(reader, header)?;
    let directions = Directions::read(reader, &levels.grid);
    levels.read_whitening(reader, bands);
    let mut is_valid = levels.read_envelopes(reader, bands, directions, Meaning::Level);
    is_valid &= levels.read_noises(reader, bands, directions, Meaning::Level);
    levels.read_tones(reader, bands);
    let is_known = levels.is_known(directions);
    if is_known && !is_valid {
        return Err(BAD_LEVELS);
    }
    levels.find_energies();
    levels.keep_last();
    Ok(is_known)
}

/// Reads the levels of two channels. Returns whether they can be used.
pub(super) fn read_pair(
    reader: &mut BitReader<'_>,
    header: &Header,
    bands: &Bands,
    [left, right]: [&mut Levels; 2],
) -> Result<bool, Fault> {
    left.has_mark = reader.bit() && reader.bits(2 * MARK_BITS) == u64::from(MARK << MARK_BITS | MARK);
    let is_coupled = reader.bit();
    right.is_balance = is_coupled;
    left.read_grid(reader, header)?;
    if is_coupled {
        (right.grid, right.is_coarse) = (left.grid, left.is_coarse);
    } else {
        right.read_grid(reader, header)?;
    }
    let left_directions = Directions::read(reader, &left.grid);
    let right_directions = Directions::read(reader, &right.grid);
    left.read_whitening(reader, bands);
    let mut is_valid = true;
    if is_coupled {
        right.whitening = [left.whitening[0], right.whitening[0]];
        is_valid &= left.read_envelopes(reader, bands, left_directions, Meaning::Level);
        is_valid &= left.read_noises(reader, bands, left_directions, Meaning::Level);
        is_valid &= right.read_envelopes(reader, bands, right_directions, Meaning::Balance);
        is_valid &= right.read_noises(reader, bands, right_directions, Meaning::Balance);
    } else {
        right.read_whitening(reader, bands);
        is_valid &= left.read_envelopes(reader, bands, left_directions, Meaning::Level);
        is_valid &= right.read_envelopes(reader, bands, right_directions, Meaning::Level);
        is_valid &= left.read_noises(reader, bands, left_directions, Meaning::Level);
        is_valid &= right.read_noises(reader, bands, right_directions, Meaning::Level);
    }
    left.read_tones(reader, bands);
    right.read_tones(reader, bands);
    let is_known = [left.is_known(left_directions), right.is_known(right_directions)] == [true; 2];
    if is_known && !is_valid {
        return Err(BAD_LEVELS);
    }
    if is_coupled {
        find_energies_of_pair(left, right);
    } else {
        left.find_energies();
        right.find_energies();
    }
    left.keep_last();
    right.keep_last();
    Ok(is_known)
}

#[cfg(test)]
mod tests {
    use super::{tables::*, *};

    #[test]
    fn codes_are_complete() {
        let lists: [&[u16]; 16] = [
            &T_ENV_15,
            &F_ENV_15,
            &T_BAL_15,
            &F_BAL_15,
            &T_ENV_30,
            &F_ENV_30,
            &T_BAL_30,
            &F_BAL_30,
            &T_NOISE,
            &T_NOISE_BAL,
            &F_IID_FINE,
            &T_IID_FINE,
            &F_IID,
            &T_IID,
            &F_ICC,
            &T_ICC,
        ];
        for list in lists {
            Codebook::<VALUE_BITS>::assert_complete(list);
        }
    }
}
