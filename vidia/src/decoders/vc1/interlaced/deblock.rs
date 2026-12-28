//! The filter for edges of blocks in interlaced frames: section 10.10.4 of the standard.

use super::super::{
    deblock::{Deblocking, filter_segment},
    workspace::{LUMA_BLOCKS, Macroblock},
};
use crate::decoders::common::blocks::picture::Plane;

/// Samples along an edge that are filtered at once.
const SEGMENT: usize = 4;

/// A macroblock and which of its borders are at the edge of the picture or slice.
#[derive(Clone, Copy)]
struct Place<'w> {
    info: &'w Macroblock,
    x: usize,
    y: usize,
    is_first_row: bool,
    is_last_row: bool,
    is_last_column: bool,
}

impl Deblocking<'_> {
    pub(crate) fn filter_interlaced(&self, planes: &mut [Plane; 3]) {
        for (plane, out) in planes.iter_mut().enumerate() {
            for filter in [Self::filter_rows, Self::filter_columns] {
                self.places().for_each(|place| filter(self, plane, out, place));
            }
        }
    }

    fn places(&self) -> impl Iterator<Item = Place<'_>> {
        let (columns, rows) = self.work.size;
        self.work
            .macroblocks
            .iter()
            .enumerate()
            .map(move |(index, info)| {
                let (x, y) = (index % columns, index / columns);
                Place {
                    info,
                    x,
                    y,
                    is_first_row: self.work.slice_starts[y],
                    is_last_row: self.work.slice_starts.get(y + 1).is_none_or(|&starts| starts),
                    is_last_column: x + 1 == columns,
                }
            })
            .take(columns * rows)
    }

    /// Edges between lines, each field on its own.
    fn filter_rows(&self, plane: usize, out: &mut Plane, place: Place<'_>) {
        let stride = out.width;
        let Place {
            info,
            x,
            y,
            is_first_row,
            is_last_row,
            ..
        } = place;
        // the edge is between the given line of the macroblock and the one two lines above
        let mut filter = |column: usize, line: usize, side: usize| {
            let start = (y * side + line) * stride + x * side + column;
            for start in [start, start + SEGMENT] {
                filter_segment(&mut out.samples, start, 2 * stride, 1, self.quantizer);
            }
        };
        if plane > 0 {
            let splits = info.transforms[LUMA_BLOCKS + plane - 1].splits_rows();
            for line in [4, 5].into_iter().filter(|_| splits && !is_first_row && !is_last_row) {
                filter(0, line, 8);
            }
            for line in [8, 9].into_iter().filter(|_| !is_last_row) {
                filter(0, line, 8);
            }
            return;
        }
        for column in [0, 1] {
            let [upper, lower] = [column, column + 2].map(|block| info.transforms[block].splits_rows());
            let edges = if info.has_field_transform {
                [
                    (8, upper),
                    (9, lower),
                    (16, !is_last_row),
                    (17, !is_last_row),
                    (0, false),
                    (0, false),
                    (0, false),
                    (0, false),
                ]
            } else {
                let (upper, lower) = (upper && !is_first_row, lower && !is_last_row);
                [
                    (4, upper),
                    (5, upper),
                    (8, true),
                    (9, true),
                    (12, lower),
                    (13, lower),
                    (16, !is_last_row),
                    (17, !is_last_row),
                ]
            };
            for (line, _) in edges.into_iter().filter(|&(_, is_filtered)| is_filtered) {
                filter(8 * column, line, 16);
            }
        }
    }

    /// Edges between columns, four lines of one field at once.
    fn filter_columns(&self, plane: usize, out: &mut Plane, place: Place<'_>) {
        let stride = out.width;
        let Place {
            info,
            x,
            y,
            is_last_column,
            ..
        } = place;
        let side = if plane == 0 { 16 } else { 8 };
        for line in (0..side).step_by(8).flat_map(|line| [line, line + 1]) {
            let start = (y * side + line) * stride + x * side;
            let row = if info.has_field_transform { line % 2 } else { line / 8 };
            for column in (4..=side).step_by(4) {
                let is_filtered = match (column == side, column % 8 == 0) {
                    (true, _) => !is_last_column,
                    (false, true) => true,
                    (false, false) if plane == 0 => info.transforms[2 * row + column / 8].splits_columns(),
                    (false, false) => info.transforms[LUMA_BLOCKS + plane - 1].splits_columns(),
                };
                if is_filtered {
                    filter_segment(&mut out.samples, start + column, 1, 2 * stride, self.quantizer);
                }
            }
        }
    }
}
