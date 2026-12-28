//! Prediction of 4x4 and 8x8 blocks from the samples around them, 8.3.1.2 and 8.3.2.2 of ITU-T H.264.
//!
//! The nine modes take samples from one line that runs from the lowest left neighbour over the corner to the last one above: plain, averaged with
//! the next one or smoothed over three. Every mode is a table of positions in these three lines.

pub(super) const MODES: usize = 9;
pub(super) const VERTICAL: u8 = 0;
pub(super) const HORIZONTAL: u8 = 1;
pub(super) const DC: u8 = 2;
const DIAGONAL_DOWN_LEFT: u8 = 3;
const DIAGONAL_DOWN_RIGHT: u8 = 4;
const VERTICAL_RIGHT: u8 = 5;
const HORIZONTAL_DOWN: u8 = 6;
const VERTICAL_LEFT: u8 = 7;
const MID_GREY: u8 = 128;

/// Length of the line for blocks of 8 samples: twice the side above, once on the left, the corner and one repeated sample at both ends.
const LONGEST: usize = 3 * 8 + 3;

/// Which neighbours of a block are decoded before it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Available {
    pub(super) left: bool,
    pub(super) top: bool,
    pub(super) corner: bool,
    pub(super) top_right: bool,
}

impl Available {
    pub(super) const fn allows(self, mode: u8) -> bool {
        match mode {
            DC => true,
            VERTICAL | DIAGONAL_DOWN_LEFT | VERTICAL_LEFT => self.top,
            DIAGONAL_DOWN_RIGHT | VERTICAL_RIGHT | HORIZONTAL_DOWN => self.top && self.left && self.corner,
            _ => self.left,
        }
    }
}

/// Position of a sample in the plain line, `averaged` with the next one or `smoothed` with both next to it.
const fn plain(at: i32) -> u8 {
    at as u8
}

const fn averaged(at: i32) -> u8 {
    at as u8 + LONGEST as u8
}

const fn smoothed(at: i32) -> u8 {
    at as u8 + 2 * LONGEST as u8
}

const fn position(mode: u8, x: i32, y: i32, side: i32) -> u8 {
    // left sample `y` is at `side - y`, the corner at `side + 1`, the sample `x` above at `side + 2 + x`
    let corner = side + 1;
    match mode {
        VERTICAL => plain(corner + 1 + x),
        HORIZONTAL => plain(side - y),
        DIAGONAL_DOWN_LEFT => smoothed(corner + 2 + x + y),
        DIAGONAL_DOWN_RIGHT => smoothed(corner + x - y),
        VERTICAL_RIGHT => {
            let across = 2 * x - y;
            if across < -1 {
                smoothed(corner + 1 + 2 * x - y)
            } else if across % 2 == 0 {
                averaged(corner + across / 2)
            } else {
                smoothed(corner + x - (y >> 1))
            }
        }
        HORIZONTAL_DOWN => {
            let across = 2 * y - x;
            if across < -1 {
                smoothed(corner - 1 + x - 2 * y)
            } else if across % 2 == 0 {
                averaged(corner - 1 - across / 2)
            } else {
                smoothed(corner - y + (x >> 1))
            }
        }
        VERTICAL_LEFT => {
            let along = corner + 1 + x + (y >> 1);
            if y % 2 == 0 {
                averaged(along)
            } else {
                smoothed(along + 1)
            }
        }
        _ => {
            let across = x + 2 * y;
            let along = side - y - (x >> 1);
            if across > 2 * side - 3 {
                plain(1)
            } else if across % 2 == 0 {
                averaged(along - 1)
            } else {
                smoothed(along - 1)
            }
        }
    }
}

const fn positions<const N: usize>(side: usize) -> [[u8; N]; MODES] {
    let mut table = [[0; N]; MODES];
    let mut mode = 0;
    while mode < MODES {
        let mut index = 0;
        while index < N {
            table[mode][index] = position(mode as u8, (index % side) as i32, (index / side) as i32, side as i32);
            index += 1;
        }
        mode += 1;
    }
    table
}

static POSITIONS_4: [[u8; 16]; MODES] = positions(4);
static POSITIONS_8: [[u8; 64]; MODES] = positions(8);

/// The three lines around a block and its mean.
pub(super) struct Edges {
    lines: [u8; 128],
    dc: u8,
}

const fn smooth(a: u8, b: u8, c: u8) -> u8 {
    ((a as u16 + 2 * b as u16 + c as u16 + 2) >> 2) as u8
}

impl Edges {
    /// The samples around the block that begins at `at`; missing ones to the right of those above are repeated.
    fn line(canvas: &[u8], stride: usize, at: usize, side: usize, available: Available) -> [u8; LONGEST] {
        let mut line = [MID_GREY; LONGEST];
        if available.left {
            for y in 0..side {
                line[side - y] = canvas[at + y * stride - 1];
            }
        }
        if available.corner {
            line[side + 1] = canvas[at - stride - 1];
        }
        if available.top {
            let count = if available.top_right { 2 * side } else { side };
            let above = &canvas[at - stride..][..count];
            line[side + 2..][..count].copy_from_slice(above);
            line[side + 2 + count..].fill(above[count - 1]);
        }
        line[0] = line[1];
        line
    }

    fn of_line(line: &[u8; LONGEST], side: usize, available: Available) -> Self {
        let mut lines = [0; 128];
        lines[..LONGEST].copy_from_slice(line);
        for at in 0..LONGEST - 1 {
            lines[LONGEST + at] = line[at].midpoint(line[at + 1]) + ((line[at] ^ line[at + 1]) & 1);
        }
        for at in 1..LONGEST - 1 {
            lines[2 * LONGEST + at] = smooth(line[at - 1], line[at], line[at + 1]);
        }
        let sum = |samples: &[u8]| samples.iter().map(|&sample| u32::from(sample)).sum::<u32>();
        let (left, top) = (sum(&line[1..=side]), sum(&line[side + 2..][..side]));
        let side = side as u32;
        let dc = match (available.left, available.top) {
            (true, true) => ((left + top + side) / (2 * side)) as u8,
            (true, false) => ((left + side / 2) / side) as u8,
            (false, true) => ((top + side / 2) / side) as u8,
            (false, false) => MID_GREY,
        };
        Self { lines, dc }
    }

    pub(super) fn of_4x4(canvas: &[u8], stride: usize, at: usize, available: Available) -> Self {
        Self::of_line(&Self::line(canvas, stride, at, 4, available), 4, available)
    }

    /// Around an 8x8 block all samples are smoothed first (8.3.2.2.1).
    pub(super) fn of_8x8(canvas: &[u8], stride: usize, at: usize, available: Available) -> Self {
        const SIDE: usize = 8;
        let line = Self::line(canvas, stride, at, SIDE, available);
        let mut filtered = line;
        for at in 1..LONGEST - 1 {
            filtered[at] = smooth(line[at - 1], line[at], line[at + 1]);
        }
        let (corner, nearest_left, nearest_top) = (SIDE + 1, SIDE, SIDE + 2);
        if !available.corner {
            filtered[nearest_left] = smooth(line[nearest_left], line[nearest_left], line[nearest_left - 1]);
            filtered[nearest_top] = smooth(line[nearest_top], line[nearest_top], line[nearest_top + 1]);
        }
        if !(available.left && available.top) {
            filtered[corner] = line[corner];
        }
        filtered[0] = filtered[1];
        filtered[LONGEST - 1] = filtered[LONGEST - 2];
        Self::of_line(&filtered, SIDE, available)
    }

    fn predict<const N: usize>(&self, mode: u8, positions: &[[u8; N]; MODES]) -> [u8; N] {
        if mode == DC {
            return [self.dc; N];
        }
        positions[usize::from(mode)].map(|at| self.lines[usize::from(at & 127)])
    }

    pub(super) fn predict_4x4(&self, mode: u8) -> [u8; 16] {
        self.predict(mode, &POSITIONS_4)
    }

    pub(super) fn predict_8x8(&self, mode: u8) -> [u8; 64] {
        self.predict(mode, &POSITIONS_8)
    }
}
