//! Inverse transforms: annex A of the standard.

use crate::decoders::common::blocks::Block;

/// How a block of 8x8 is divided.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Transform {
    #[default]
    Whole,
    /// Four of 4x4.
    Quarters,
    /// Two of 8x4, one above the other.
    Rows,
    /// Two of 4x8 next to each other.
    Columns,
}

/// Part of a block in rows of eight.
#[derive(Debug, Clone, Copy)]
pub(super) struct Part {
    pub(super) offset: usize,
    pub(super) width: usize,
    pub(super) height: usize,
    /// Quarters of the block that it covers, the first one in the highest of four bits.
    pub(super) quarters: u8,
}

const fn part(offset: usize, width: usize, height: usize, quarters: u8) -> Part {
    Part {
        offset,
        width,
        height,
        quarters,
    }
}

const WHOLE: [Part; 1] = [part(0, 8, 8, 0b1111)];
const QUARTERS: [Part; 4] = [
    part(0, 4, 4, 0b1000),
    part(4, 4, 4, 0b0100),
    part(32, 4, 4, 0b0010),
    part(36, 4, 4, 0b0001),
];
const ROWS: [Part; 2] = [part(0, 8, 4, 0b1100), part(32, 8, 4, 0b0011)];
const COLUMNS: [Part; 2] = [part(0, 4, 8, 0b1010), part(4, 4, 8, 0b0101)];

impl Transform {
    pub(super) const fn parts(self) -> &'static [Part] {
        match self {
            Self::Whole => &WHOLE,
            Self::Quarters => &QUARTERS,
            Self::Rows => &ROWS,
            Self::Columns => &COLUMNS,
        }
    }

    /// Whether there is an edge in the middle between left and right.
    pub(super) const fn splits_columns(self) -> bool {
        matches!(self, Self::Columns | Self::Quarters)
    }

    /// Whether there is an edge in the middle between top and bottom.
    pub(super) const fn splits_rows(self) -> bool {
        matches!(self, Self::Rows | Self::Quarters)
    }
}

#[inline]
fn eight(x: [i32; 8]) -> [i32; 8] {
    let (sum, difference) = (12 * (x[0] + x[4]), 12 * (x[0] - x[4]));
    let (long, short) = (16 * x[2] + 6 * x[6], 6 * x[2] - 16 * x[6]);
    let even = [sum + long, difference + short, difference - short, sum - long];
    let odd = [
        16 * x[1] + 15 * x[3] + 9 * x[5] + 4 * x[7],
        15 * x[1] - 4 * x[3] - 16 * x[5] - 9 * x[7],
        9 * x[1] - 16 * x[3] + 4 * x[5] + 15 * x[7],
        4 * x[1] - 9 * x[3] + 15 * x[5] - 16 * x[7],
    ];
    std::array::from_fn(|at| {
        if at < 4 {
            even[at] + odd[at]
        } else {
            even[7 - at] - odd[7 - at]
        }
    })
}

#[inline]
const fn four([x0, x1, x2, x3]: [i32; 4]) -> [i32; 4] {
    let (sum, difference) = (17 * (x0 + x2), 17 * (x0 - x2));
    let (long, short) = (22 * x1 + 10 * x3, 10 * x1 - 22 * x3);
    [sum + long, difference + short, difference - short, sum - long]
}

const FIRST_SHIFT: u32 = 3;
const SECOND_SHIFT: u32 = 7;

/// Transforms one part of a block in place.
pub(super) fn inverse(block: &mut Block, part: Part) {
    let first = |value: i32| (value + (1 << (FIRST_SHIFT - 1))) >> FIRST_SHIFT;
    let second = |value: i32| (value + (1 << (SECOND_SHIFT - 1))) >> SECOND_SHIFT;
    for row in 0..part.height {
        let start = part.offset + row * 8;
        if part.width == 8 {
            let values = eight(std::array::from_fn(|column| block[start + column]));
            block[start..start + 8].copy_from_slice(&values.map(first));
        } else {
            let values = four(std::array::from_fn(|column| block[start + column]));
            block[start..start + 4].copy_from_slice(&values.map(first));
        }
    }
    for start in part.offset..part.offset + part.width {
        if part.height == 8 {
            let values = eight(std::array::from_fn(|row| block[start + row * 8]));
            for (row, value) in values.into_iter().enumerate() {
                // the lower half is rounded differently
                block[start + row * 8] = second(value + i32::from(row >= 4));
            }
        } else {
            let values = four(std::array::from_fn(|row| block[start + row * 8]));
            for (row, value) in values.into_iter().enumerate() {
                block[start + row * 8] = second(value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_single_coefficient_is_flat() {
        for transform in [
            Transform::Whole,
            Transform::Quarters,
            Transform::Rows,
            Transform::Columns,
        ] {
            let mut block = [0; 64];
            for part in transform.parts() {
                block[part.offset] = 64;
                inverse(&mut block, *part);
            }
            let (least, most) = (block.iter().min().unwrap(), block.iter().max().unwrap());
            assert!(*least > 0 && most - least <= 1, "{transform:?} {block:?}");
        }
    }

    #[test]
    fn quarters_are_in_order() {
        let covered = |transform: Transform| transform.parts().iter().fold(0, |all, part| all | part.quarters);
        assert_eq!(
            [Transform::Quarters, Transform::Rows, Transform::Columns].map(covered),
            [0b1111; 3]
        );
    }
}
