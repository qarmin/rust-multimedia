//! What coefficients are multiplied with, clauses 8.5.8 and 8.5.9.

use crate::decoders::h264::{
    parameters::scaling::ScalingLists,
    tables::small::{FIELD_4X4, FIELD_8X8, ZIGZAG_4X4, ZIGZAG_8X8},
};

/// Steps of the quantiser that double the factor.
const OCTAVE: usize = 6;
const LISTS: usize = 6;

/// Factors of 4x4 blocks for coefficients with two even indices, two odd ones and the others, equation 8-315.
static SMALL_FACTORS: [[i32; 3]; OCTAVE] = [
    [10, 16, 13],
    [11, 18, 14],
    [13, 20, 16],
    [14, 23, 18],
    [16, 25, 20],
    [18, 29, 23],
];

/// Equation 8-318.
static LARGE_FACTORS: [[i32; 6]; OCTAVE] = [
    [20, 18, 32, 19, 25, 24],
    [22, 19, 35, 21, 28, 26],
    [26, 23, 42, 24, 33, 31],
    [28, 25, 45, 26, 35, 33],
    [32, 28, 51, 30, 40, 38],
    [36, 32, 58, 34, 46, 43],
];

const fn small_factor(row: usize, column: usize) -> usize {
    match (row % 2, column % 2) {
        (0, 0) => 0,
        (1, 1) => 1,
        _ => 2,
    }
}

const fn large_factor(row: usize, column: usize) -> usize {
    match (row % 4, column % 4) {
        (0, 0) => 0,
        (1 | 3, 1 | 3) => 1,
        (2, 2) => 2,
        (0, 1 | 3) | (1 | 3, 0) => 3,
        (0, 2) | (2, 0) => 4,
        _ => 5,
    }
}

/// `LevelScale4x4` and `LevelScale8x8` by scaling list and `qP % 6`, column by column like the coefficients.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Scales {
    pub(crate) small: [[[i32; 16]; OCTAVE]; LISTS],
    pub(crate) large: [[[i32; 64]; OCTAVE]; LISTS],
}

impl Scales {
    pub(crate) fn new(lists: &ScalingLists) -> Box<Self> {
        let mut scales = Box::new(Self {
            small: [[[0; 16]; OCTAVE]; LISTS],
            large: [[[0; 64]; OCTAVE]; LISTS],
        });
        for list in 0..LISTS {
            for step in 0..OCTAVE {
                for (index, scale) in scales.small[list][step].iter_mut().enumerate() {
                    let (row, column) = (index % 4, index / 4);
                    let weight = i32::from(lists.small[list][row * 4 + column]);
                    *scale = weight * SMALL_FACTORS[step][small_factor(row, column)];
                }
                for (index, scale) in scales.large[list][step].iter_mut().enumerate() {
                    let (row, column) = (index % 8, index / 8);
                    let weight = i32::from(lists.large[list][row * 8 + column]);
                    *scale = weight * LARGE_FACTORS[step][large_factor(row, column)];
                }
            }
        }
        scales
    }
}

/// What follows the multiplication, where the quantiser counts in octaves.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Shift {
    up: u32,
    rounding: i32,
    down: u32,
}

impl Shift {
    /// Bits of the factors of 4x4 blocks.
    pub(crate) const SMALL: u32 = 4;
    /// Bits of the factors of 8x8 blocks and of transformed DC values.
    pub(crate) const LARGE: u32 = 6;

    pub(crate) const fn new(quantiser: usize, bits: u32) -> Self {
        let octave = (quantiser / OCTAVE) as u32;
        if octave >= bits {
            Self {
                up: octave - bits,
                rounding: 0,
                down: 0,
            }
        } else {
            Self {
                up: 0,
                rounding: 1 << (bits - octave - 1),
                down: bits - octave,
            }
        }
    }

    #[inline(always)]
    pub(crate) const fn apply(self, value: i32, scale: i32) -> i32 {
        (value.wrapping_mul(scale) << self.up).wrapping_add(self.rounding) >> self.down
    }
}

pub(crate) const fn step(quantiser: usize) -> usize {
    quantiser % OCTAVE
}

/// `QPC` of table 8-15 for a sum of `QPY` and an offset, which is at most 51.
pub(crate) fn chroma_quantiser(sum: i32) -> i32 {
    const FIRST: i32 = 30;
    static QUANTISERS: [i8; 22] = [
        29, 30, 31, 32, 32, 33, 34, 34, 35, 35, 36, 36, 37, 37, 37, 38, 38, 38, 39, 39, 39, 39,
    ];
    if sum < FIRST {
        return sum;
    }
    QUANTISERS[(sum - FIRST) as usize].into()
}

const fn by_column<const N: usize, const SIDE: usize>(scan: &[u8; N]) -> [u8; N] {
    let mut places = [0; N];
    let mut index = 0;
    while index < N {
        let place = scan[index] as usize;
        places[index] = (place % SIDE * SIDE + place / SIDE) as u8;
        index += 1;
    }
    places
}

/// Places of the coefficients in a column by column block, for frame and for field macroblocks.
pub(crate) static SMALL_SCANS: [[u8; 16]; 2] = [by_column::<16, 4>(&ZIGZAG_4X4), by_column::<16, 4>(&FIELD_4X4)];
pub(crate) static LARGE_SCANS: [[u8; 64]; 2] = [by_column::<64, 8>(&ZIGZAG_8X8), by_column::<64, 8>(&FIELD_8X8)];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_lists_are_divided_away() {
        let scales = Scales::new(&ScalingLists::FLAT);
        let shift = Shift::new(26, Shift::SMALL);
        assert_eq!(shift.apply(3, scales.small[0][step(26)][0]), 3 * 13 * 16);
        let shift = Shift::new(5, Shift::SMALL);
        assert_eq!(shift.apply(-1, scales.small[0][5][0]), -18);
    }

    #[test]
    fn frame_scans_begin_along_the_row() {
        assert_eq!(SMALL_SCANS[0][1], 4);
        assert_eq!(SMALL_SCANS[1][1], 1);
        assert_eq!(LARGE_SCANS[0][1], 8);
        assert_eq!(LARGE_SCANS[1][1], 1);
    }

    #[test]
    fn chroma_is_quantised_less() {
        assert_eq!([0, 29, 30, 39, 51].map(chroma_quantiser), [0, 29, 29, 35, 39]);
    }
}
