//! Blocks and macroblocks of a picture and the order that the stream has them in (chapter 2). Rows count from the bottom.

use super::header::{Headers, PLANES};
use crate::decoders::common::media::Chroma;

pub(super) const BLOCK: usize = 8;
/// Blocks along each side of a super block.
const SUPER_BLOCK: usize = 4;
/// Column and row of each block in a super block.
#[rustfmt::skip]
const BLOCK_ORDER: [(usize, usize); 16] = [
    (0, 0), (1, 0), (1, 1), (0, 1), (0, 2), (0, 3), (1, 3), (1, 2),
    (2, 2), (2, 3), (3, 3), (3, 2), (3, 1), (2, 1), (2, 0), (3, 0),
];
const MACROBLOCK_ORDER: [(usize, usize); 4] = [(0, 0), (0, 1), (1, 1), (1, 0)];

/// Blocks of a plane.
#[derive(Clone, Copy)]
pub(super) struct PlaneLayout {
    pub(super) columns: usize,
    pub(super) rows: usize,
    /// Number of the first block.
    pub(super) first: usize,
    /// Blocks along each side of a macroblock.
    pub(super) in_macroblock: (usize, usize),
}

impl PlaneLayout {
    pub(super) const fn blocks(&self) -> usize {
        self.columns * self.rows
    }

    pub(super) const fn block_at(&self, column: usize, row: usize) -> usize {
        self.first + row * self.columns + column
    }
}

pub(super) struct Layout {
    /// In macroblocks.
    pub(super) columns: usize,
    pub(super) planes: [PlaneLayout; PLANES],
    /// Blocks in the order of the stream; they are numbered by rows, plane after plane.
    pub(super) blocks: Vec<u32>,
    /// Where each super block ends in `blocks`.
    pub(super) super_blocks: Vec<u32>,
    /// Column and row of the macroblocks in the order of the stream.
    pub(super) macroblocks: Vec<(u32, u32)>,
}

/// Places within a plane, one square after the other.
fn squares(
    size: (usize, usize),
    side: usize,
    order: &'static [(usize, usize)],
) -> impl Iterator<Item = impl Iterator<Item = (usize, usize)>> {
    let corners =
        (0..size.1.div_ceil(side)).flat_map(move |row| (0..size.0.div_ceil(side)).map(move |column| (column, row)));
    corners.map(move |(column, row)| {
        let places = order.iter().map(move |&(x, y)| (column * side + x, row * side + y));
        places.filter(move |&(x, y)| x < size.0 && y < size.1)
    })
}

impl Layout {
    pub(super) fn new(headers: &Headers) -> Self {
        let (columns, rows) = headers.size;
        let of_chroma = match headers.chroma {
            Chroma::Yuv422 => (1, 2),
            Chroma::Yuv444 => (2, 2),
            _ => (1, 1),
        };
        let mut first = 0;
        let planes = [(2, 2), of_chroma, of_chroma].map(|in_macroblock| {
            let plane = PlaneLayout {
                columns: columns * in_macroblock.0,
                rows: rows * in_macroblock.1,
                first,
                in_macroblock,
            };
            first += plane.blocks();
            plane
        });
        let mut blocks = Vec::with_capacity(first);
        let mut super_blocks = Vec::new();
        for plane in &planes {
            for square in squares((plane.columns, plane.rows), SUPER_BLOCK, &BLOCK_ORDER) {
                blocks.extend(square.map(|(column, row)| plane.block_at(column, row) as u32));
                super_blocks.push(blocks.len() as u32);
            }
        }
        let macroblocks = squares((columns, rows), SUPER_BLOCK / 2, &MACROBLOCK_ORDER).flatten();
        Self {
            columns,
            planes,
            blocks,
            super_blocks,
            macroblocks: macroblocks.map(|(column, row)| (column as u32, row as u32)).collect(),
        }
    }

    /// Luma blocks of a macroblock by rows.
    pub(super) fn luma_of_macroblock(&self, (column, row): (usize, usize)) -> [usize; 4] {
        let plane = &self.planes[0];
        [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(x, y)| plane.block_at(2 * column + x, 2 * row + y))
    }

    pub(super) fn luma_blocks(&self) -> usize {
        self.planes[0].blocks()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_of_the_example_in_the_specification() {
        let blocks: Vec<_> = squares((30, 6), SUPER_BLOCK, &BLOCK_ORDER).flatten().collect();
        assert_eq!(blocks.len(), 180);
        let at = |column, row| blocks.iter().position(|&place| place == (column, row)).unwrap();
        assert_eq!([at(0, 0), at(3, 0), at(2, 1), at(0, 3), at(28, 0)], [0, 15, 13, 5, 112]);
        assert_eq!([at(0, 4), at(1, 5), at(2, 4), at(29, 5)], [120, 122, 126, 178]);
        let macroblocks: Vec<_> = squares((15, 3), 2, &MACROBLOCK_ORDER).flatten().collect();
        assert_eq!(macroblocks[1..5], [(0, 1), (1, 1), (1, 0), (2, 0)]);
        assert_eq!(macroblocks[27..32], [(13, 0), (14, 0), (14, 1), (0, 2), (1, 2)]);
    }
}
