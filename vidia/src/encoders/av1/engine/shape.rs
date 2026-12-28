//! Sides of blocks and transforms.

/// Largest number of coefficients along a side that is coded; the higher ones of larger transforms count as zero.
pub const MAX_CODED: usize = 32;

/// Binary logarithms of the sides in units of four samples.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Shape {
    pub across: u8,
    pub down: u8,
}

impl Shape {
    pub const fn new(across: u8, down: u8) -> Self {
        Self { across, down }
    }

    pub const fn square(side: u8) -> Self {
        Self::new(side, side)
    }

    pub const fn columns(self) -> usize {
        1 << self.across
    }

    pub const fn rows(self) -> usize {
        1 << self.down
    }

    pub const fn width(self) -> usize {
        4 << self.across
    }

    pub const fn height(self) -> usize {
        4 << self.down
    }

    pub const fn samples(self) -> usize {
        self.width() * self.height()
    }

    pub const fn larger(self) -> u8 {
        if self.across > self.down {
            self.across
        } else {
            self.down
        }
    }

    pub const fn smaller(self) -> u8 {
        if self.across < self.down {
            self.across
        } else {
            self.down
        }
    }

    /// The same area of a chroma plane.
    pub const fn chroma(self) -> Self {
        Self::new(self.across.saturating_sub(1), self.down.saturating_sub(1))
    }

    /// The parts that a transform is divided into: halves of the longer side, quarters of a square.
    pub const fn divided(self) -> Self {
        if self.across > self.down {
            Self::new(self.across - 1, self.down)
        } else if self.down > self.across {
            Self::new(self.across, self.down - 1)
        } else {
            Self::square(self.across.saturating_sub(1))
        }
    }

    /// The class of sizes that share probabilities (`txSzCtx` of the specification).
    pub const fn class(self) -> usize {
        ((self.smaller() + self.larger() + 1) >> 1) as usize
    }

    /// Coefficients along the sides that are coded.
    pub fn coded(self) -> (usize, usize) {
        (self.width().min(MAX_CODED), self.height().min(MAX_CODED))
    }

    /// Places of the parts of this area that have the shape `part`, in units of four samples, row by row.
    pub fn tiles(self, part: Self) -> impl Iterator<Item = (usize, usize)> {
        let columns = (0..self.columns()).step_by(part.columns());
        (0..self.rows())
            .step_by(part.rows())
            .flat_map(move |y| columns.clone().map(move |x| (x, y)))
    }
}
