//! Scalefactors, and the gain of every band that they make.

#![expect(clippy::indexing_slicing, reason = "all indexes are those of arrays of fixed size")]

use alloc::boxed::Box;

use super::{
    bands::{Blocks, MAX_BANDS, WINDOWS},
    side_info::Granule,
};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{
    bits::BitReader,
    codecs::mpeg::header::{FrameHeader, Version},
    lazy::LazyLock,
};

const GROUPS: usize = 4;
/// Raises the highest bands of long blocks, from the band 11 on.
const RAISED_FROM: usize = 11;
const RAISED: [u8; 10] = [1, 1, 1, 1, 2, 2, 3, 3, 3, 2];
/// The global gain for a gain of 1.
const NEUTRAL_GAIN: i32 = 210;

/// Bits of the first and the last two groups in MPEG 1.
const GROUP_BITS: [(u8, u8); 16] = [
    (0, 0),
    (0, 1),
    (0, 2),
    (0, 3),
    (3, 0),
    (1, 1),
    (1, 2),
    (1, 3),
    (2, 1),
    (2, 2),
    (2, 3),
    (3, 1),
    (3, 2),
    (3, 3),
    (4, 2),
    (4, 3),
];

/// Where the scalefactors of the second channel say how both channels share a band.
pub(super) const NO_POSITION: u8 = u8::MAX;

#[derive(Debug, Clone, Copy)]
pub(super) struct Scalefactors {
    values: [u8; MAX_BANDS],
    /// The same values as positions between left and right, [`NO_POSITION`] where they mean none.
    pub(super) positions: [u8; MAX_BANDS],
}

impl Default for Scalefactors {
    fn default() -> Self {
        Self {
            values: [0; MAX_BANDS],
            positions: [0; MAX_BANDS],
        }
    }
}

/// Number of bits and of scalefactors in each group.
type Groups = [(u8, u8); GROUPS];

fn groups_of_mpeg_1(granule: &Granule) -> Groups {
    let (first, last) = GROUP_BITS[usize::from(granule.scalefactor_compression) % GROUP_BITS.len()];
    match granule.layout.long {
        0 => [(first, 9), (first, 9), (last, 9), (last, 9)],
        22 => [(first, 6), (first, 5), (last, 5), (last, 5)],
        _ => [(first, 8), (first, 9), (last, 9), (last, 9)],
    }
}

fn groups_of_mpeg_2(granule: &Granule, is_intensity: bool) -> Groups {
    /// For long, short and mixed blocks.
    type Counts = [[u8; GROUPS]; 3];
    let code = granule.scalefactor_compression;
    let split = |code: u16, moduli: [u16; GROUPS]| {
        let mut rest = code;
        let mut bits = [0; GROUPS];
        for (bits, modulus) in bits.iter_mut().zip(moduli).rev() {
            *bits = (rest % modulus) as u8;
            rest /= modulus;
        }
        bits
    };
    let (bits, counts): ([u8; GROUPS], Counts) = if is_intensity {
        match code / 2 {
            code @ 0..180 => (
                split(code, [5, 6, 6, 1]),
                [[7, 7, 7, 0], [12, 12, 12, 0], [6, 15, 12, 0]],
            ),
            code @ 180..244 => (
                split(code - 180, [4, 4, 4, 1]),
                [[6, 6, 6, 3], [12, 9, 9, 6], [6, 12, 9, 6]],
            ),
            code => (
                split(code - 244, [4, 3, 1, 1]),
                [[8, 8, 5, 0], [15, 12, 9, 0], [6, 18, 9, 0]],
            ),
        }
    } else {
        match code {
            0..400 => (split(code, [5, 5, 4, 4]), [[6, 5, 5, 5], [9, 9, 9, 9], [6, 9, 9, 9]]),
            400..500 => (
                split(code - 400, [5, 5, 4, 1]),
                [[6, 5, 7, 3], [9, 9, 12, 6], [6, 9, 12, 6]],
            ),
            _ => (
                split(code - 500, [4, 3, 1, 1]),
                [[11, 10, 0, 0], [18, 18, 0, 0], [15, 18, 0, 0]],
            ),
        }
    };
    let counts = counts[granule.blocks as usize];
    core::array::from_fn(|index| (bits[index], counts[index]))
}

impl Scalefactors {
    /// Replaces the scalefactors of the last granule, of which some may be reused.
    pub(super) fn read(
        &mut self,
        reader: &mut BitReader<'_>,
        header: FrameHeader,
        granule: &Granule,
        is_intensity: bool,
    ) {
        let is_first_version = header.version == Version::Mpeg1;
        let groups = if is_first_version {
            groups_of_mpeg_1(granule)
        } else {
            groups_of_mpeg_2(granule, is_intensity)
        };
        let mut band = 0;
        for (index, (bits, count)) in groups.into_iter().enumerate() {
            let bands = band..band + usize::from(count);
            band = bands.end;
            if granule.reused << index & 8 != 0 {
                continue;
            }
            let largest = ((1_u16 << bits) - 1) as u8;
            for band in bands {
                let value = reader.bits(u32::from(bits)) as u8;
                self.values[band] = value;
                let has_no_meaning = !is_first_version && bits > 0 && value == largest;
                self.positions[band] = if has_no_meaning { NO_POSITION } else { value };
            }
        }
        // The last band has no scalefactor.
        self.values[band..].fill(0);
        self.positions[band..].fill(0);
    }

    /// The factor of every band.
    pub(super) fn gains(&self, granule: &Granule) -> [f32; MAX_BANDS] {
        let shift = if granule.has_large_steps { 2 } else { 1 };
        let base = i32::from(granule.global_gain) - NEUTRAL_GAIN;
        let powers = &**QUARTER_POWERS;
        core::array::from_fn(|band| {
            let mut value = i32::from(self.values[band]);
            let mut lowered = 0;
            if band >= granule.layout.long {
                let window = (band - granule.layout.long) % WINDOWS;
                lowered = 8 * i32::from(granule.window_gains[window]);
            } else if granule.is_raised && granule.blocks == Blocks::Long && band >= RAISED_FROM {
                value += RAISED.get(band - RAISED_FROM).map_or(0, |&raised| i32::from(raised));
            }
            let exponent = base - lowered - (value << shift);
            powers[usize::try_from(exponent + LOWEST_EXPONENT).unwrap_or(0)]
        })
    }
}

/// Below the lowest gain that a granule can have.
const LOWEST_EXPONENT: i32 = NEUTRAL_GAIN + 8 * 7 + (18 << 2);
const EXPONENTS: usize = LOWEST_EXPONENT as usize + 256;

/// `2 ^ (index / 4)`, from `-LOWEST_EXPONENT` on.
static QUARTER_POWERS: LazyLock<Box<[f32; EXPONENTS]>> = LazyLock::new(|| {
    Box::new(core::array::from_fn(|index| {
        (f64::from(index as i32 - LOWEST_EXPONENT) / 4.0).exp2() as f32
    }))
});
