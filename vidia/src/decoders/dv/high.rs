//! Frames of high definition, 100 Mbit/s: SMPTE ST 370 clauses 3.7 and 4.1 to 4.3.

use std::sync::LazyLock;

use crate::decoders::dv::{
    layout::{Arrangement, COLUMNS, Position, ROWS_DOWN, SEGMENTS_IN_SEQUENCE},
    tables::{Map, Scan},
};

/// Of a macroblock.
const SIDE: usize = 16;
/// Super blocks of a divided block across, and macroblocks of one.
const SUPER_BLOCKS_ACROSS: usize = 5;
const SUPER_BLOCK: usize = 27;
/// Macroblocks of a super block across with 1080 lines, where it is a rectangle, and with 720.
const ACROSS_OF_1080: usize = 9;
const ACROSS_OF_720: usize = 6;
/// The last macroblocks of 1080 lines have half of the height and twice the width.
const BOTTOM: usize = 1072;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Of1080And60,
    Of1080And50,
    /// Two of these pictures share the numbers of four channels.
    Of720 {
        is_second: bool,
    },
}

const fn ordinary(column: usize, y: usize) -> Position {
    Position {
        x: column * SIDE,
        y,
        arrangement: Arrangement::Square,
    }
}

const fn at_the_bottom(number: usize) -> Position {
    Position {
        x: number * 2 * SIDE,
        y: BOTTOM,
        arrangement: Arrangement::Row,
    }
}

impl Kind {
    /// Place of a macroblock by the channel, the part of a frame, the number of its segment there and its own number in
    /// that; `None` for parts that stay empty.
    pub(crate) fn position(
        self,
        channel: usize,
        sequence: usize,
        segment: usize,
        macroblock: usize,
    ) -> Option<Position> {
        let number = sequence * SEGMENTS_IN_SEQUENCE + segment;
        if self == Self::Of1080And50 {
            const ROWS: usize = 11;
            if sequence == ROWS {
                return (channel == 0).then(|| at_the_edge(macroblock * SUPER_BLOCK + segment));
            }
            let row = (4 * channel + number % ROWS + ROWS_DOWN[macroblock]) % ROWS;
            let (row, column) = in_picture_of_1080(channel, row, COLUMNS[macroblock], number / ROWS);
            return Some(ordinary(column, (row + 1) * SIDE));
        }
        const ROWS: usize = 10;
        const STEPS: usize = ROWS / 2;
        if sequence >= ROWS {
            return None;
        }
        let half = STEPS * SUPER_BLOCK;
        let (place, step) = (number % half / STEPS, number % STEPS);
        let row = |channel| (4 * channel + number / half + 2 * step + ROWS_DOWN[macroblock]) % ROWS;
        let column = COLUMNS[macroblock];
        Some(if let Self::Of720 { is_second } = self {
            let row = row(channel + if is_second { 2 } else { 0 });
            let place = row * SUPER_BLOCK + place;
            let column = (2 * column + channel) * ACROSS_OF_720 + place % ACROSS_OF_720;
            ordinary(column, place / ACROSS_OF_720 * SIDE)
        } else {
            let (row, column) = in_picture_of_1080(channel, row(channel), column, place);
            put_back(row, column)
        })
    }
}

/// Figures 23 to 29: row and column of a macroblock by its divided block, super block and number in that.
const fn in_picture_of_1080(divided: usize, row: usize, column: usize, place: usize) -> (usize, usize) {
    const ROWS: usize = SUPER_BLOCK / ACROSS_OF_1080;
    let down = row * ROWS + place / ACROSS_OF_1080;
    let across = (2 * column + divided % 2) * ACROSS_OF_1080 + place % ACROSS_OF_1080;
    (2 * down + divided / 2, across)
}

/// Figure 21: the first row of macroblocks and the last one.
const fn at_the_edge(number: usize) -> Position {
    const ACROSS: usize = 2 * SUPER_BLOCKS_ACROSS * ACROSS_OF_1080;
    if number < ACROSS {
        ordinary(number, 0)
    } else {
        at_the_bottom(number - ACROSS)
    }
}

/// Figure 20: pictures of 80 macroblocks across are coded with 90, and the ten last columns come from the first rows and
/// from the last ones.
const fn put_back(row: usize, column: usize) -> Position {
    const ACROSS: usize = 80;
    const MOVED: usize = 10;
    const ROWS: usize = 60;
    const ABOVE: usize = 4;
    const BELOW: usize = 3;
    const BELOW_FROM: usize = ACROSS / MOVED * ABOVE;
    const BOTTOM_FROM: usize = BELOW_FROM + ACROSS / MOVED * BELOW;
    if column < ACROSS {
        return ordinary(column, (ABOVE + row) * SIDE);
    }
    let column = column - ACROSS;
    if row < BELOW_FROM {
        ordinary(row / ABOVE * MOVED + column, row % ABOVE * SIDE)
    } else if row < BOTTOM_FROM {
        let row = row - BELOW_FROM;
        ordinary(row / BELOW * MOVED + column, (ABOVE + ROWS + row % BELOW) * SIDE)
    } else {
        at_the_bottom((row - BOTTOM_FROM) * MOVED + column)
    }
}

/// Figures 33 and 34, which are the same.
const LUMA_OF_1080: Map = [
    [128, 16, 17, 18, 18, 19, 42, 44],
    [16, 17, 18, 18, 19, 38, 43, 45],
    [17, 18, 19, 19, 40, 41, 45, 48],
    [18, 18, 19, 40, 41, 42, 46, 49],
    [18, 19, 40, 41, 42, 43, 48, 101],
    [19, 38, 41, 42, 43, 44, 98, 104],
    [42, 43, 45, 46, 48, 98, 109, 116],
    [44, 45, 48, 49, 101, 104, 116, 123],
];
const CHROMA_OF_1080: Map = [
    [128, 16, 17, 25, 26, 26, 42, 44],
    [16, 17, 25, 25, 26, 38, 43, 91],
    [17, 25, 26, 27, 40, 41, 91, 96],
    [25, 25, 27, 40, 41, 84, 93, 197],
    [26, 26, 40, 41, 84, 86, 191, 203],
    [26, 38, 41, 84, 86, 177, 197, 209],
    [42, 43, 91, 93, 191, 197, 219, 232],
    [44, 91, 96, 197, 203, 209, 232, 246],
];
/// Figure 35.
const LUMA_OF_720: Map = [
    [128, 16, 17, 18, 18, 19, 42, 44],
    [16, 17, 18, 18, 19, 38, 43, 68],
    [17, 18, 19, 19, 40, 41, 68, 96],
    [18, 18, 19, 40, 41, 63, 92, 98],
    [18, 19, 40, 41, 63, 86, 96, 202],
    [19, 38, 41, 63, 86, 88, 196, 208],
    [42, 43, 68, 92, 96, 196, 218, 232],
    [44, 68, 96, 98, 202, 208, 232, 246],
];
/// Half of what the figure has, whose numbers are all even. The fifth and the sixth place are not symmetric there either,
/// and noise coded by ffmpeg comes out closer with it than with the same number in both.
const CHROMA_OF_720: Map = [
    [64, 12, 13, 18, 18, 19, 42, 44],
    [12, 13, 18, 18, 19, 38, 43, 91],
    [13, 18, 19, 19, 40, 41, 91, 96],
    [18, 18, 19, 40, 41, 84, 93, 197],
    [18, 19, 40, 41, 84, 96, 191, 203],
    [19, 38, 41, 84, 86, 177, 197, 209],
    [42, 43, 91, 93, 191, 197, 219, 232],
    [44, 91, 96, 197, 203, 209, 232, 246],
];

/// Orders of coefficients for blocks of luma and of chroma.
pub(crate) fn scans(kind: Kind) -> &'static [Scan; 2] {
    static OF_1080: LazyLock<[Scan; 2]> =
        LazyLock::new(|| [Scan::high(&LUMA_OF_1080, 1), Scan::high(&CHROMA_OF_1080, 1)]);
    static OF_720: LazyLock<[Scan; 2]> = LazyLock::new(|| [Scan::high(&LUMA_OF_720, 1), Scan::high(&CHROMA_OF_720, 2)]);
    match kind {
        Kind::Of720 { .. } => &OF_720,
        Kind::Of1080And60 | Kind::Of1080And50 => &OF_1080,
    }
}

/// Table 26, whose classes double the step each time. The number 0 is not used.
pub(crate) fn step(number: usize, class: usize) -> f32 {
    const STEPS: [u8; 16] = [1, 1, 2, 3, 4, 5, 6, 7, 8, 16, 18, 20, 22, 24, 28, 52];
    f32::from(STEPS[number]) * [1.0, 2.0, 4.0, 8.0][class]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::dv::layout::SEGMENT;

    fn covers(kinds: &[Kind], sequences: usize, channels: usize, (width, height): (usize, usize)) {
        for &kind in kinds {
            let mut seen = vec![0_u8; width / 8 * height / 8];
            for channel in 0..channels {
                for sequence in 0..sequences {
                    for (segment, macroblock) in
                        (0..SEGMENTS_IN_SEQUENCE).flat_map(|segment| (0..SEGMENT).map(move |block| (segment, block)))
                    {
                        let Some(position) = kind.position(channel, sequence, segment, macroblock) else {
                            continue;
                        };
                        let (across, down) = match position.arrangement {
                            Arrangement::Row => (4, 1),
                            _ => (2, 2),
                        };
                        for (x, y) in (0..across).flat_map(|x| (0..down).map(move |y| (x, y))) {
                            seen[(position.y / 8 + y) * width / 8 + position.x / 8 + x] += 1;
                        }
                    }
                }
            }
            assert!(seen.iter().all(|&count| count == 1), "{kind:?}");
        }
    }

    #[test]
    fn macroblocks_cover_the_picture_once() {
        covers(&[Kind::Of1080And60], 10, 4, (1280, 1080));
        covers(&[Kind::Of1080And50], 12, 4, (1440, 1080));
        let pictures = [false, true].map(|is_second| Kind::Of720 { is_second });
        covers(&pictures, 10, 2, (960, 720));
        covers(&pictures, 12, 2, (960, 720));
    }

    #[test]
    fn matrices_are_symmetric() {
        for matrix in [LUMA_OF_1080, CHROMA_OF_1080, LUMA_OF_720] {
            for (row, column) in (0..8).flat_map(|row| (0..row).map(move |column| (row, column))) {
                assert_eq!(matrix[row][column], matrix[column][row], "{row} {column}");
            }
        }
    }
}
