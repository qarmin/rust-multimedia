//! Scalefactor bands: the parts of the spectrum that share a gain.

#![expect(clippy::indexing_slicing, reason = "all indexes are those of arrays of fixed size")]

use super::super::header::{FrameHeader, Version};

pub(super) const LINES: usize = 576;
pub(super) const WINDOWS: usize = 3;
/// Lines that keep long blocks when the others of a granule are short.
pub(super) const MIXED_LINES: usize = 36;
const LONG_BANDS: usize = 22;
const SHORT_BANDS: usize = 13;
/// Long bands of a mixed granule, then the short ones, with some room.
pub(super) const MAX_BANDS: usize = 40;

/// Widths of the bands of a granule; those of short blocks come once for every window.
#[derive(Debug, Clone, Copy)]
pub(super) struct Layout {
    widths: [u8; MAX_BANDS],
    count: usize,
    /// How many of them are long.
    pub(super) long: usize,
}

impl Layout {
    pub(super) fn widths(&self) -> &[u8] {
        &self.widths[..self.count]
    }

    const fn new() -> Self {
        Self {
            widths: [0; MAX_BANDS],
            count: 0,
            long: 0,
        }
    }

    const fn push(&mut self, width: u8) {
        self.widths[self.count] = width;
        self.count += 1;
    }

    const fn of_long_blocks(widths: &[u8; LONG_BANDS], end: usize) -> Self {
        let mut layout = Self::new();
        let mut line = 0;
        while line < end {
            let width = widths[layout.count];
            layout.push(width);
            line += width as usize;
        }
        layout.long = layout.count;
        layout
    }

    /// Adds the short bands from a line of each window on.
    const fn with_short_blocks(mut self, widths: &[u8; SHORT_BANDS], start: usize) -> Self {
        let (mut band, mut line) = (0, 0);
        while band < SHORT_BANDS {
            let end = line + widths[band] as usize;
            if end > start {
                let first = if line > start { line } else { start };
                let mut window = 0;
                while window < WINDOWS {
                    self.push((end - first) as u8);
                    window += 1;
                }
            }
            line = end;
            band += 1;
        }
        self
    }
}

/// How the blocks of a granule are cut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Blocks {
    Long,
    Short,
    Mixed,
}

pub(super) fn layout(header: FrameHeader, blocks: Blocks) -> &'static Layout {
    let version = match header.version {
        Version::Mpeg1 => 0,
        Version::Mpeg2 => 1,
        Version::Mpeg25 => 2,
    };
    &LAYOUTS[version * 3 + usize::from(header.frequency_index)][blocks as usize]
}

static LAYOUTS: [[Layout; 3]; WIDTHS.len()] = {
    let mut layouts = [[Layout::new(); 3]; WIDTHS.len()];
    let mut index = 0;
    while index < WIDTHS.len() {
        let (long, short) = &WIDTHS[index];
        layouts[index] = [
            Layout::of_long_blocks(long, LINES),
            Layout::new().with_short_blocks(short, 0),
            Layout::of_long_blocks(long, MIXED_LINES).with_short_blocks(short, MIXED_LINES / WINDOWS),
        ];
        index += 1;
    }
    layouts
};

/// Widths of long and short bands for 44.1, 48 and 32 kHz, then for a half and a quarter of these rates.
const WIDTHS: [([u8; LONG_BANDS], [u8; SHORT_BANDS]); 9] = [
    (
        [
            4, 4, 4, 4, 4, 4, 6, 6, 8, 8, 10, 12, 16, 20, 24, 28, 34, 42, 50, 54, 76, 158,
        ],
        [4, 4, 4, 4, 6, 8, 10, 12, 14, 18, 22, 30, 56],
    ),
    (
        [
            4, 4, 4, 4, 4, 4, 6, 6, 6, 8, 10, 12, 16, 18, 22, 28, 34, 40, 46, 54, 54, 192,
        ],
        [4, 4, 4, 4, 6, 6, 10, 12, 14, 16, 20, 26, 66],
    ),
    (
        [
            4, 4, 4, 4, 4, 4, 6, 6, 8, 10, 12, 16, 20, 24, 30, 38, 46, 56, 68, 84, 102, 26,
        ],
        [4, 4, 4, 4, 6, 8, 12, 16, 20, 26, 34, 42, 12],
    ),
    (WIDTHS_OF_LOW_RATES, [4, 4, 4, 6, 6, 8, 10, 14, 18, 26, 32, 42, 18]),
    (
        [
            6, 6, 6, 6, 6, 6, 8, 10, 12, 14, 16, 18, 22, 26, 32, 38, 46, 54, 62, 70, 76, 36,
        ],
        [4, 4, 4, 6, 8, 10, 12, 14, 18, 24, 32, 44, 12],
    ),
    (WIDTHS_OF_LOW_RATES, SHORT_WIDTHS_OF_LOW_RATES),
    (WIDTHS_OF_LOW_RATES, SHORT_WIDTHS_OF_LOW_RATES),
    (WIDTHS_OF_LOW_RATES, SHORT_WIDTHS_OF_LOW_RATES),
    (
        [
            12, 12, 12, 12, 12, 12, 16, 20, 24, 28, 32, 40, 48, 56, 64, 76, 90, 2, 2, 2, 2, 2,
        ],
        [8, 8, 8, 12, 16, 20, 24, 28, 36, 2, 2, 2, 26],
    ),
];
const WIDTHS_OF_LOW_RATES: [u8; LONG_BANDS] = [
    6, 6, 6, 6, 6, 6, 8, 10, 12, 14, 16, 20, 24, 28, 32, 38, 46, 52, 60, 68, 58, 54,
];
const SHORT_WIDTHS_OF_LOW_RATES: [u8; SHORT_BANDS] = [4, 4, 4, 6, 8, 10, 12, 14, 18, 24, 30, 40, 18];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_layout_covers_the_spectrum() {
        for [long, short, mixed] in &LAYOUTS {
            for layout in [long, short, mixed] {
                let lines: usize = layout.widths().iter().map(|&width| usize::from(width)).sum();
                assert_eq!(lines, LINES);
            }
            assert_eq!((long.long, long.count), (22, 22));
            assert_eq!((short.long, short.count), (0, 39));
            let start: usize = mixed.widths()[..mixed.long]
                .iter()
                .map(|&width| usize::from(width))
                .sum();
            assert_eq!(start, MIXED_LINES);
        }
    }
}
