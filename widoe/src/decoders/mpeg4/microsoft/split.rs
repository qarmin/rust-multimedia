//! Blocks of `WMV2` whose halves have a transform each.

use super::{
    Version,
    block::{LATE_SCANS, SCANS},
    options::read_ternary,
};
use crate::decoders::common::{
    blocks::{Block, bits::BitReader},
    windows_media::scan,
};

/// What coefficients that follow each other are for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    Whole,
    /// Four rows of eight samples, above or below.
    Wide,
    /// Eight rows of four samples, on the left or on the right.
    Tall,
}

impl Part {
    pub(super) fn read(bits: &mut BitReader<'_>) -> Self {
        [Self::Whole, Self::Wide, Self::Tall][read_ternary(bits)]
    }

    /// Places of the coefficients in rows of eight, in the order of the stream.
    pub(super) const fn scan(self, version: Version) -> &'static [u8] {
        match (self, version) {
            (Self::Wide, _) => &scan::SIMPLE_8X4,
            (Self::Tall, _) => &scan::SIMPLE_4X8,
            (Self::Whole, Version::Wmv1 | Version::Wmv2) => LATE_SCANS.inter,
            (Self::Whole, _) => SCANS.inter,
        }
    }

    /// Where the first sample of the second half is.
    const fn second(self) -> usize {
        match self {
            Self::Whole => 0,
            Self::Wide => 4 * 8,
            Self::Tall => 4,
        }
    }
}

/// Which halves of a block have coefficients.
pub(super) fn read_coded_halves(bits: &mut BitReader<'_>) -> [bool; 2] {
    [[false, true], [true, true], [true, false]][read_ternary(bits)]
}

/// Bits of fraction of the factors, those kept between the passes and those that go away at the end.
const PRECISION: u32 = 12;
const KEPT: u32 = 4;
const FIRST_SHIFT: u32 = PRECISION - KEPT;
const SECOND_SHIFT: u32 = PRECISION + KEPT;

/// `sqrt(2 / 8) * cos(k * pi / 16)` for k from 1 to 7, that of 4 being also the factor of the mean, and the same with
/// `sqrt(2 / 4)` and `pi / 8` for four samples.
const LONG: [i32; 7] = [2009, 1892, 1703, 1448, 1138, 784, 400];
const SHORT: [i32; 3] = [2676, 2048, 1108];

fn transform_long(x: [i32; 8]) -> [i32; 8] {
    let [c1, c2, c3, c4, c5, c6, c7] = LONG;
    let (sum, difference) = ((x[0] + x[4]) * c4, (x[0] - x[4]) * c4);
    let (outer, inner) = (x[2] * c2 + x[6] * c6, x[2] * c6 - x[6] * c2);
    let even = [sum + outer, difference + inner, difference - inner, sum - outer];
    let odd = [
        x[1] * c1 + x[3] * c3 + x[5] * c5 + x[7] * c7,
        x[1] * c3 - x[3] * c7 - x[5] * c1 - x[7] * c5,
        x[1] * c5 - x[3] * c1 + x[5] * c7 + x[7] * c3,
        x[1] * c7 - x[3] * c5 + x[5] * c3 - x[7] * c1,
    ];
    std::array::from_fn(|at| {
        if at < 4 {
            even[at] + odd[at]
        } else {
            even[7 - at] - odd[7 - at]
        }
    })
}

fn transform_short(x: [i32; 4]) -> [i32; 4] {
    let [c1, c2, c3] = SHORT;
    let (sum, difference) = ((x[0] + x[2]) * c2, (x[0] - x[2]) * c2);
    let (outer, inner) = (x[1] * c1 + x[3] * c3, x[1] * c3 - x[3] * c1);
    [sum + outer, difference + inner, difference - inner, sum - outer]
}

const fn shifted(value: i32, by: u32) -> i32 {
    (value + (1 << (by - 1))) >> by
}

/// Transforms one half and adds it to the samples of the block it belongs to.
pub(super) fn add_half(part: Part, is_second: bool, coefficients: &Block, samples: &mut Block) {
    let start = if is_second { part.second() } else { 0 };
    // rows first, as the numbers of the stream keep the sums of both passes within 32 bits
    let mut half = [[0; 8]; 8];
    for (to, from) in half.iter_mut().zip(coefficients.as_chunks::<8>().0) {
        if part == Part::Wide {
            *to = transform_long(*from).map(|value| shifted(value, FIRST_SHIFT));
        } else {
            let [a, b, c, d, ..] = *from;
            to[..4].copy_from_slice(&transform_short([a, b, c, d]).map(|value| shifted(value, FIRST_SHIFT)));
        }
    }
    let (columns, rows) = if part == Part::Wide { (8, 4) } else { (4, 8) };
    for column in 0..columns {
        let line: [i32; 8] = std::array::from_fn(|row| half[row][column]);
        let line = if part == Part::Wide {
            let [a, b, c, d] = transform_short([line[0], line[1], line[2], line[3]]);
            [a, b, c, d, 0, 0, 0, 0]
        } else {
            transform_long(line)
        };
        for (row, value) in line.into_iter().enumerate().take(rows) {
            samples[start + row * 8 + column] += shifted(value, SECOND_SHIFT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_do_not_touch_each_other() {
        for part in [Part::Wide, Part::Tall] {
            let mut coefficients = [0; 64];
            // the mean times the square root of 32
            coefficients[0] = 566;
            for is_second in [false, true] {
                let mut samples = [0; 64];
                add_half(part, is_second, &coefficients, &mut samples);
                for (index, &sample) in samples.iter().enumerate() {
                    let place = if part == Part::Wide { index / 8 } else { index % 8 };
                    assert_eq!(sample, if (place >= 4) == is_second { 100 } else { 0 });
                }
            }
        }
    }
}
