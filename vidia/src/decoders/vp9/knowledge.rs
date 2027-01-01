//! Which parts of a picture come from its data or an earlier picture, where lost parts were left out of some pictures.

use super::{
    block::{BlockInfo, Reference},
    header::Size,
    parser::Place,
    picture::Picture,
};

/// Eighths of a sample in an 8x8 unit.
const UNIT: isize = 64;
/// Part of a block that stands for the whole.
const WHOLE: usize = 3;

pub(super) struct Knowledge<'a> {
    pub(super) references: [Option<&'a Picture>; 3],
    /// The 8x8 units without any data, where there are such.
    pub(super) filled: &'a [bool],
    pub(super) size: Size,
}

impl Picture {
    /// Whether something is known of the samples at a place, in 8x8 units, that may lie outside.
    fn knows(&self, row: isize, column: isize) -> bool {
        let inside = |place: isize, count: usize| place.clamp(0, count.saturating_sub(1) as isize) as usize;
        let index = inside(row, self.size.rows()) * self.size.columns() + inside(column, self.size.columns());
        self.known.get(index).copied().unwrap_or(true)
    }
}

impl Knowledge<'_> {
    /// Notes what is known of a block.
    pub(super) fn pass_on(&self, known: &mut [bool], place: Place, info: &BlockInfo, has_coefficients: bool) {
        let (columns, rows) = (self.size.columns(), self.size.rows());
        let first = place.row * columns + place.column;
        let neighbours = [(place.column > 0).then(|| first - 1), first.checked_sub(columns)];
        // one without coefficients goes on with what is around it
        let is_told = has_coefficients || neighbours.into_iter().flatten().all(|index| known[index]);
        for row in place.row..rows.min(place.row + info.size.rows()) {
            for column in place.column..columns.min(place.column + info.size.columns()) {
                let index = row * columns + column;
                known[index] = if info.is_inter() {
                    self.is_shown_before(info, Place { row, column })
                } else {
                    is_told && !self.filled.get(index).copied().unwrap_or(false)
                };
            }
        }
    }

    fn is_shown_before(&self, info: &BlockInfo, place: Place) -> bool {
        info.references
            .iter()
            .zip(&info.vectors)
            .filter(|&(&reference, _)| reference != Reference::None)
            .all(|(&reference, vectors)| {
                let moved = |place: usize, vector: i16, own: usize, other: usize| {
                    let moved = place as isize + (isize::from(vector) + UNIT / 2).div_euclid(UNIT);
                    if own == other {
                        moved
                    } else {
                        moved * other as isize / own.max(1) as isize
                    }
                };
                self.references[reference as usize - 1].is_none_or(|picture| {
                    let (size, vector) = (picture.size, vectors[WHOLE]);
                    picture.knows(
                        moved(place.row, vector.row, self.size.rows(), size.rows()),
                        moved(place.column, vector.column, self.size.columns(), size.columns()),
                    )
                })
            })
    }
}
