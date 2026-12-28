//! Shapes of the parts of a macroblock that move together, tables 7-13 to 7-18.

/// Columns and rows of blocks of 4x4 samples.
pub(super) type Size = (usize, usize);

/// How a macroblock is split, or a quarter of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Split {
    None,
    /// Into an upper and a lower half.
    Rows,
    Columns,
    Quarters,
}

/// Bits of the lists that a partition uses.
pub(super) const FIRST: u8 = 1;
pub(super) const SECOND: u8 = 2;
pub(super) const BOTH: u8 = FIRST | SECOND;

/// What `mb_type` or `sub_mb_type` tell, with the lists of both halves.
#[derive(Debug, Clone, Copy)]
pub(super) struct Partition {
    pub(super) split: Split,
    pub(super) lists: [u8; 2],
}

const fn partition(split: Split, first: u8, second: u8) -> Partition {
    Partition {
        split,
        lists: [first, second],
    }
}

/// Table 7-13 without the types of four parts.
pub(super) static PARTITIONS_P: [Partition; 3] = [
    partition(Split::None, FIRST, FIRST),
    partition(Split::Rows, FIRST, FIRST),
    partition(Split::Columns, FIRST, FIRST),
];

/// Table 7-14 from the second type on, without the one of four parts.
pub(super) static PARTITIONS_B: [Partition; 21] = [
    partition(Split::None, FIRST, FIRST),
    partition(Split::None, SECOND, SECOND),
    partition(Split::None, BOTH, BOTH),
    partition(Split::Rows, FIRST, FIRST),
    partition(Split::Columns, FIRST, FIRST),
    partition(Split::Rows, SECOND, SECOND),
    partition(Split::Columns, SECOND, SECOND),
    partition(Split::Rows, FIRST, SECOND),
    partition(Split::Columns, FIRST, SECOND),
    partition(Split::Rows, SECOND, FIRST),
    partition(Split::Columns, SECOND, FIRST),
    partition(Split::Rows, FIRST, BOTH),
    partition(Split::Columns, FIRST, BOTH),
    partition(Split::Rows, SECOND, BOTH),
    partition(Split::Columns, SECOND, BOTH),
    partition(Split::Rows, BOTH, FIRST),
    partition(Split::Columns, BOTH, FIRST),
    partition(Split::Rows, BOTH, SECOND),
    partition(Split::Columns, BOTH, SECOND),
    partition(Split::Rows, BOTH, BOTH),
    partition(Split::Columns, BOTH, BOTH),
];

/// Table 7-17.
pub(super) static PARTS_P: [Partition; 4] = [
    partition(Split::None, FIRST, FIRST),
    partition(Split::Rows, FIRST, FIRST),
    partition(Split::Columns, FIRST, FIRST),
    partition(Split::Quarters, FIRST, FIRST),
];

/// Table 7-18 from the second type on.
pub(super) static PARTS_B: [Partition; 12] = [
    partition(Split::None, FIRST, FIRST),
    partition(Split::None, SECOND, SECOND),
    partition(Split::None, BOTH, BOTH),
    partition(Split::Rows, FIRST, FIRST),
    partition(Split::Columns, FIRST, FIRST),
    partition(Split::Rows, SECOND, SECOND),
    partition(Split::Columns, SECOND, SECOND),
    partition(Split::Rows, BOTH, BOTH),
    partition(Split::Columns, BOTH, BOTH),
    partition(Split::Quarters, FIRST, FIRST),
    partition(Split::Quarters, SECOND, SECOND),
    partition(Split::Quarters, BOTH, BOTH),
];

/// Parts of a square, with places and sizes in blocks.
pub(super) fn parts(split: Split, side: usize) -> ([Size; 4], Size, usize) {
    let half = side / 2;
    match split {
        Split::None => ([(0, 0); 4], (side, side), 1),
        Split::Rows => ([(0, 0), (0, half), (0, 0), (0, 0)], (side, half), 2),
        Split::Columns => ([(0, 0), (half, 0), (0, 0), (0, 0)], (half, side), 2),
        Split::Quarters => ([(0, 0), (half, 0), (0, half), (half, half)], (half, half), 4),
    }
}

/// The quarters of the macroblock that a partition covers.
pub(super) fn quarters_of((x, y): Size, (width, height): Size) -> impl Iterator<Item = usize> {
    (y / 2..(y + height).div_ceil(2))
        .flat_map(move |row| (x / 2..(x + width).div_ceil(2)).map(move |column| row * 2 + column))
}
