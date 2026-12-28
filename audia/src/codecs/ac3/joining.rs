//! Channels that share their high lines in one joint channel, and pairs that were sent as sum and difference (clauses 6.4 and 6.5).
#![expect(
    clippy::indexing_slicing,
    reason = "parts end at 18 and lines at 253, which is checked when they are read"
)]

use super::{Fault, allocation::LINES, extension::Extension, lines::SCALES, noise::Noise};
use crate::bits::BitReader;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

const PARTS: usize = 18;
const PART_LINES: usize = 12;
const FIRST_LINE: usize = 37;

const fn line_of(part: usize) -> usize {
    FIRST_LINE + part * PART_LINES
}

/// Which lines are joint, the same for all channels that take part.
#[derive(Debug, Clone)]
pub(super) struct Joining {
    /// Code of the first part, which also tells how many bands of sums there are.
    pub(super) first_part: usize,
    end_part: usize,
    is_joined: [bool; PARTS],
}

impl Default for Joining {
    fn default() -> Self {
        const USUAL: [usize; 8] = [8, 10, 11, 13, 14, 15, 16, 17];
        Self {
            first_part: 0,
            end_part: 0,
            is_joined: core::array::from_fn(|part| USUAL.contains(&part)),
        }
    }
}

impl Joining {
    /// `extension` stands behind the joint lines and tells their end. Only E-AC-3 may leave the bands out.
    pub(super) fn read(
        &mut self,
        reader: &mut BitReader<'_>,
        extension: Option<&Extension>,
        is_enhanced: bool,
    ) -> Result<(), Fault> {
        self.first_part = reader.bits(4) as usize;
        self.end_part = match extension {
            None => reader.bits(4) as usize + 3,
            Some(Extension { start_code, .. }) if *start_code < 6 => start_code + 1,
            Some(extension) => extension.start_code * 2 - 4,
        };
        if self.first_part >= self.end_part {
            return Err(Fault::Damaged("the joint lines end before they begin"));
        }
        if !is_enhanced || reader.bit() {
            for is_joined in &mut self.is_joined[self.first_part + 1..self.end_part] {
                *is_joined = reader.bit();
            }
        }
        Ok(())
    }

    pub(super) const fn lines(&self) -> core::ops::Range<usize> {
        line_of(self.first_part)..line_of(self.end_part)
    }

    /// Band of each part.
    fn bands(&self) -> impl Iterator<Item = (usize, usize)> {
        let mut band = 0;
        (self.first_part..self.end_part).map(move |part| {
            band += usize::from(part > self.first_part && !self.is_joined[part]);
            (part, band)
        })
    }

    pub(super) fn count_bands(&self) -> usize {
        self.bands().last().map_or(0, |(_, band)| band + 1)
    }
}

/// Share of the joint channel in one channel, for each band.
pub(super) type Shares = [f32; PARTS];

pub(super) fn read_shares(reader: &mut BitReader<'_>, bands: usize, shares: &mut Shares) {
    /// The joint channel is that much weaker than the sum of all.
    const HEADROOM: f32 = 8.0;
    let range = reader.bits(2) as i32 * 3;
    for share in &mut shares[..bands] {
        let shift = reader.bits(4) as i32;
        let value = reader.bits(4) as f32;
        let value = if shift == 15 {
            value / 16.0
        } else {
            (value + 16.0) / 32.0
        };
        *share = value * HEADROOM * 0.5_f32.powi(shift + range);
    }
}

/// The joint channel of a block.
pub(super) struct Joint<'a> {
    pub(super) values: &'a [f32; LINES],
    pub(super) quantizers: &'a [u8; LINES],
    pub(super) exponents: &'a [u8; LINES],
}

/// Writes the joint lines of one channel. `inverted` marks bands with the other sign.
pub(super) fn split(
    joining: &Joining,
    joint: &Joint<'_>,
    shares: &Shares,
    inverted: Option<&[bool; PARTS]>,
    mut noise: Option<&mut Noise>,
    out: &mut [f32; LINES],
) {
    for (part, band) in joining.bands() {
        let is_inverted = inverted.is_some_and(|inverted| inverted[band]);
        let share = if is_inverted { -shares[band] } else { shares[band] };
        for line in line_of(part)..line_of(part + 1) {
            let value = match &mut noise {
                Some(noise) if joint.quantizers[line] == 0 => {
                    noise.value() * SCALES[usize::from(joint.exponents[line])]
                }
                _ => joint.values[line],
            };
            out[line] = value * share;
        }
    }
}

const PAIR_STARTS: [usize; 5] = [13, 25, 37, 61, LINES];

/// Turns sum and difference into left and right, in the bands marked for it.
pub(super) fn separate(is_sum: [bool; 4], end: usize, left: &mut [f32; LINES], right: &mut [f32; LINES]) {
    for (band, is_sum) in PAIR_STARTS.array_windows::<2>().zip(is_sum) {
        let lines = band[0]..band[1].min(end);
        if is_sum && !lines.is_empty() {
            for (left, right) in left[lines.clone()].iter_mut().zip(&mut right[lines]) {
                (*left, *right) = (*left + *right, *left - *right);
            }
        }
    }
}
