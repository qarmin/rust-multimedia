//! Which macroblocks lie next to the current one, clauses 6.4.8 to 6.4.12.

use super::canvas::{Canvas, Info, Kind};
use crate::decoders::h264::picture::Sample;

/// A row of 4x4 blocks of a macroblock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Side {
    pub(super) macroblock: usize,
    pub(super) row: usize,
}

/// The macroblock that is decoded.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Place {
    pub(super) x: usize,
    /// Counts the second macroblock of a pair as the lower one, also when both are fields.
    pub(super) y: usize,
    pub(super) index: usize,
    pub(super) slice: u32,
    /// Macroblocks come in pairs.
    pub(super) is_paired: bool,
    /// A field macroblock in a frame.
    pub(super) is_field: bool,
}

impl Place {
    pub(super) const fn is_lower(&self) -> bool {
        self.is_paired && self.y & 1 == 1
    }
}

/// Neighbours that are in no slice or in another one have the number of the last, absent macroblock.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Near {
    /// To the left of each row of 4x4 blocks of luma.
    pub(super) left: [Side; 4],
    /// To the left of the two rows of 4x4 blocks of chroma in 4:2:0.
    pub(super) left_chroma: [Side; 2],
    /// Up and to the left of the first block of each row.
    pub(super) corners: [Side; 4],
    /// The lowest row of blocks is the one that touches.
    pub(super) above: usize,
    pub(super) above_right: usize,
}

const LAST_ROW: usize = 3;
const ROWS_OF_LUMA: usize = 16;
const ROWS_OF_CHROMA: usize = 8;

/// Table 6-4 for places to the left of the macroblock: which macroblock of the pair, and the row in it.
const fn left_place(place: &Place, is_left_field: bool, row: usize, height: usize) -> (usize, usize) {
    let lower = place.is_lower() as usize;
    match (place.is_field, is_left_field) {
        (false, false) | (true, true) => (lower, row),
        (false, true) => (row % 2, usize::midpoint(row, lower * height)),
        (true, false) => {
            let row = 2 * row + lower;
            (row / height, row % height)
        }
    }
}

impl Near {
    pub(super) fn find<S: Sample>(canvas: &Canvas<S>, place: &Place) -> Self {
        if place.is_paired {
            Self::in_pairs(canvas, place)
        } else {
            Self::plain(canvas, place)
        }
    }

    fn plain<S: Sample>(canvas: &Canvas<S>, place: &Place) -> Self {
        let width = canvas.shape.width;
        let absent = canvas.shape.macroblocks();
        let known = |is_inside: bool, distance: usize| {
            let index = place.index.wrapping_sub(distance);
            if is_inside && canvas.infos.get(index).is_some_and(|info| info.slice == place.slice) {
                index
            } else {
                absent
            }
        };
        let (has_left, has_above) = (place.x > 0, place.y > 0);
        let left = known(has_left, 1);
        let side = |row| Side { macroblock: left, row };
        let corner = Side {
            macroblock: known(has_left && has_above, width + 1),
            row: LAST_ROW,
        };
        Self {
            left: [side(0), side(1), side(2), side(3)],
            left_chroma: [side(0), side(1)],
            corners: [corner, side(0), side(1), side(2)],
            above: known(has_above, width),
            above_right: known(has_above && place.x + 1 < width, width - 1),
        }
    }

    fn in_pairs<S: Sample>(canvas: &Canvas<S>, place: &Place) -> Self {
        let width = canvas.shape.width;
        let absent = canvas.shape.macroblocks();
        let top = place.index - if place.is_lower() { width } else { 0 };
        let known = |is_inside: bool, distance: usize| {
            let index = top.wrapping_sub(distance);
            let info = canvas
                .infos
                .get(index)
                .filter(|info| is_inside && info.slice == place.slice);
            info.map(|info| (index, info.is_field))
        };
        let (has_left, has_above) = (place.x > 0, place.y > 1);
        // pairs lie two rows apart
        let left_pair = known(has_left, 1);
        let left = |row: usize, height: usize| {
            let Some((index, is_field)) = left_pair else {
                return Side {
                    macroblock: absent,
                    row: 0,
                };
            };
            let (lower, row) = left_place(place, is_field, row, height);
            Side {
                macroblock: index + lower * width,
                row: row / 4,
            }
        };
        // the macroblock of a pair above whose last row touches this one
        let touching = |pair: Option<(usize, bool)>| {
            pair.map_or(absent, |(index, is_field)| {
                let is_first = place.is_field && !place.is_lower() && is_field;
                index + if is_first { 0 } else { width }
            })
        };
        let is_second_row = place.is_lower() && !place.is_field;
        let corner = if is_second_row {
            match left_pair {
                Some((index, true)) => {
                    let row = (ROWS_OF_LUMA - 1) / 2;
                    Side {
                        macroblock: index + width,
                        row: row / 4,
                    }
                }
                Some((index, false)) => Side {
                    macroblock: index,
                    row: LAST_ROW,
                },
                None => Side {
                    macroblock: absent,
                    row: 0,
                },
            }
        } else {
            Side {
                macroblock: touching(known(has_left && has_above, 2 * width + 1)),
                row: LAST_ROW,
            }
        };
        Self {
            left: [0, 4, 8, 12].map(|row| left(row, ROWS_OF_LUMA)),
            left_chroma: [0, 4].map(|row| left(row, ROWS_OF_CHROMA)),
            corners: [
                corner,
                left(3, ROWS_OF_LUMA),
                left(7, ROWS_OF_LUMA),
                left(11, ROWS_OF_LUMA),
            ],
            above: if is_second_row {
                top
            } else {
                touching(known(has_above, 2 * width))
            },
            above_right: if is_second_row {
                absent
            } else {
                touching(known(has_above && place.x + 1 < width, 2 * width - 1))
            },
        }
    }
}

/// Whether prediction inside of the picture keeps away from what was predicted from other pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Constraint {
    None,
    /// `constrained_intra_pred_flag`: every sample counts by the macroblock it lies in.
    Standard,
    /// Where a pair of fields lies next to one of frames, x264 judges the whole left edge by the upper macroblock.
    LikeX264,
}

/// Which macroblocks prediction inside of the picture may use, clause 8.3.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Usable {
    /// By quarters of the left edge, from the top.
    pub(super) left: [bool; 4],
    pub(super) above: bool,
    pub(super) above_right: bool,
    pub(super) corner: bool,
}

impl Usable {
    /// For a macroblock of this kind.
    pub(super) fn find(
        infos: &[Info],
        near: &Near,
        place: &Place,
        width: usize,
        constraint: Constraint,
        kind: Kind,
    ) -> Self {
        let absent = infos.len() - 1;
        let is_allowed = |other: Kind| other.is_intra() && (other != Kind::IntraSwitching || other == kind);
        let is_usable =
            |index: usize| index != absent && (constraint == Constraint::None || is_allowed(infos[index].kind));
        let first = near.left[0].macroblock;
        let left = if constraint == Constraint::LikeX264 {
            [is_usable(first); 4]
        } else if place.is_paired && !place.is_field && infos[first].is_field {
            // rows of both fields lie next to every part of a frame macroblock
            [is_usable(first) && is_usable(first + width); 4]
        } else {
            near.left.map(|side| is_usable(side.macroblock))
        };
        Self {
            left,
            above: is_usable(near.above),
            above_right: is_usable(near.above_right),
            corner: is_usable(near.corners[0].macroblock),
        }
    }
}
