//! One bit for every macroblock of a picture, coded in its header: section 8.7 of the standard.

use super::tables::Tables;
use crate::decoders::common::blocks::bits::BitReader;

/// Marks of the macroblocks.
#[derive(Debug, Clone, Default)]
pub(super) enum Bitplane {
    /// Not sent, nothing is marked.
    #[default]
    Empty,
    /// Each macroblock begins with its own mark.
    InMacroblocks,
    Coded(Vec<bool>),
}

#[derive(Clone, Copy)]
enum Mode {
    Pairs,
    Sixes,
    Rows,
    Columns,
}

/// Places of the marks that a run of tiles covers.
struct Grid {
    marks: Vec<bool>,
    columns: usize,
    rows: usize,
}

impl Grid {
    fn pairs(&mut self, bits: &mut BitReader<'_>) {
        let (single, pairs) = self.marks.split_at_mut((self.columns * self.rows) % 2);
        for mark in single {
            *mark = bits.flag();
        }
        for pair in pairs.as_chunks_mut::<2>().0 {
            if bits.flag() {
                *pair = if bits.flag() {
                    [true, true]
                } else {
                    let is_second = bits.flag();
                    [!is_second, is_second]
                };
            }
        }
    }

    /// Rows without the columns before the first one.
    fn whole_rows(&mut self, bits: &mut BitReader<'_>, from_column: usize, rows: std::ops::Range<usize>) {
        for row in rows {
            if bits.flag() {
                for column in from_column..self.columns {
                    self.marks[row * self.columns + column] = bits.flag();
                }
            }
        }
    }

    fn whole_columns(&mut self, bits: &mut BitReader<'_>, columns: std::ops::Range<usize>) {
        for column in columns {
            if bits.flag() {
                for row in 0..self.rows {
                    self.marks[row * self.columns + column] = bits.flag();
                }
            }
        }
    }

    fn sixes(&mut self, bits: &mut BitReader<'_>, tables: &Tables) -> Option<()> {
        let is_vertical = self.rows.is_multiple_of(3) && !self.columns.is_multiple_of(3);
        let (width, height) = if is_vertical { (2, 3) } else { (3, 2) };
        let (left, top) = (self.columns % width, self.rows % height);
        for row in (top..self.rows).step_by(height) {
            for column in (left..self.columns).step_by(width) {
                let symbols = tables.six_symbols.read(bits)?;
                for place in 0..width * height {
                    let at = (row + place / width) * self.columns + column + place % width;
                    self.marks[at] = symbols >> place & 1 != 0;
                }
            }
        }
        self.whole_columns(bits, 0..left);
        self.whole_rows(bits, left, 0..top);
        Some(())
    }

    /// The marks were coded as differences to a neighbor; `corner` stands for it where there is none that fits.
    fn undo_differences(&mut self, corner: bool) {
        for at in 0..self.marks.len() {
            let left = (!at.is_multiple_of(self.columns)).then(|| self.marks[at - 1]);
            let above = at.checked_sub(self.columns).map(|above| self.marks[above]);
            self.marks[at] ^= match (left, above) {
                (Some(left), Some(above)) if left != above => corner,
                (_, Some(neighbor)) | (Some(neighbor), None) => neighbor,
                (None, None) => corner,
            };
        }
    }
}

/// `None` when every macroblock carries its own mark; else also whether the marks are coded as differences.
fn read_mode(bits: &mut BitReader<'_>) -> Option<(Mode, bool)> {
    if bits.flag() {
        return Some((if bits.flag() { Mode::Sixes } else { Mode::Pairs }, false));
    }
    if bits.flag() {
        return Some((if bits.flag() { Mode::Columns } else { Mode::Rows }, false));
    }
    if bits.flag() {
        return Some((Mode::Pairs, true));
    }
    bits.flag().then_some((Mode::Sixes, true))
}

impl Bitplane {
    /// `None` if the bits have no meaning.
    pub(super) fn read(bits: &mut BitReader<'_>, tables: &Tables, (columns, rows): (usize, usize)) -> Option<Self> {
        let is_inverted = bits.flag();
        let Some((mode, has_differences)) = read_mode(bits) else {
            return Some(Self::InMacroblocks);
        };
        let mut grid = Grid {
            marks: vec![false; columns * rows],
            columns,
            rows,
        };
        match mode {
            Mode::Pairs => grid.pairs(bits),
            Mode::Sixes => grid.sixes(bits, tables)?,
            Mode::Rows => grid.whole_rows(bits, 0, 0..rows),
            Mode::Columns => grid.whole_columns(bits, 0..columns),
        }
        if has_differences {
            grid.undo_differences(is_inverted);
        } else if is_inverted {
            grid.marks.iter_mut().for_each(|mark| *mark = !*mark);
        }
        (!bits.is_overread()).then_some(Self::Coded(grid.marks))
    }

    /// The mark of the macroblock whose data comes next.
    pub(super) fn mark(&self, bits: &mut BitReader<'_>, macroblock: usize) -> bool {
        match self {
            Self::Empty => false,
            Self::InMacroblocks => bits.flag(),
            Self::Coded(marks) => marks[macroblock],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(data: &[u8], size: (usize, usize)) -> Vec<bool> {
        let tables = Tables::new();
        match Bitplane::read(&mut BitReader::new(data), &tables, size) {
            Some(Bitplane::Coded(marks)) => marks,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn rows_that_are_empty_take_one_bit() {
        // no inversion, mode 010, an empty row, a row of 101
        assert_eq!(
            read(&[0b0010_0110, 0b1000_0000], (3, 2)),
            [false, false, false, true, false, true]
        );
    }

    #[test]
    fn differences_follow_equal_neighbors() {
        // inverted, mode 001, no differences at all: everything is like the corner
        assert_eq!(read(&[0b1001_0000], (2, 2)), [true; 4]);
    }

    #[test]
    fn pairs_begin_with_the_odd_one() {
        // no inversion, mode 10, a single 1, then the pair 01
        assert_eq!(read(&[0b0101_1010], (3, 1)), [true, false, true]);
    }

    #[test]
    fn sixes_take_the_rest_as_columns() {
        // no inversion, mode 11, the tile with its first mark only, then a column with both marks
        assert_eq!(
            read(&[0b0110_0101, 0b1100_0000], (4, 2)),
            [true, true, false, false, true, false, false, false]
        );
    }
}
