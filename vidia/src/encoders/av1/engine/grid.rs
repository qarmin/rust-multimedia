//! What is known of the blocks that are decided, by units of 4x4 samples: all contexts of the syntax come from here.

use super::{coef::NO_LEVELS, motion::Vector, palette::Colors, shape::Shape};

/// Units along the sides of a superblock.
pub const SUPERBLOCK: usize = 16;
pub const NO_REFERENCE: u8 = 0;
/// References from this one on count as later pictures in the syntax.
const FIRST_BACKWARD: u8 = 5;

#[derive(Clone, Copy)]
pub struct Cell {
    pub shape: Shape,
    /// Of the luma.
    pub transform: Shape,
    /// From 1 on; `NO_REFERENCE` in the first place for an intra block, in the second for one with one reference.
    pub refs: [u8; 2],
    pub vectors: [Vector; 2],
    /// Whether a vector was coded with a difference.
    pub is_new: bool,
    pub is_skipped: bool,
    pub mode: u8,
    pub filter: u8,
    /// What the contexts of coefficients want to know, by plane.
    pub kept: [u8; 3],
    pub palette: Colors,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            shape: Shape::square(1),
            transform: Shape::square(1),
            refs: [NO_REFERENCE; 2],
            vectors: [Vector::default(); 2],
            is_new: false,
            is_skipped: false,
            mode: 0,
            filter: 0,
            kept: [NO_LEVELS; 3],
            palette: Colors::default(),
        }
    }
}

impl Cell {
    pub const fn is_intra(&self) -> bool {
        self.refs[0] == NO_REFERENCE
    }

    pub const fn is_compound(&self) -> bool {
        self.refs[1] != NO_REFERENCE
    }

    const fn is_backward(&self) -> bool {
        self.refs[0] >= FIRST_BACKWARD
    }

    /// Both references on the same side.
    const fn is_one_sided(&self) -> bool {
        self.is_backward() == (self.refs[1] >= FIRST_BACKWARD)
    }

    /// The sides that count for the depth of the transforms of an intra block.
    pub fn depth_shape(&self) -> Shape {
        if self.is_intra() { self.transform } else { self.shape }
    }
}

#[derive(Clone)]
pub struct Grid {
    pub columns: usize,
    pub rows: usize,
    cells: Vec<Cell>,
}

/// The order in which the units of a superblock are decided.
fn order(x: usize, y: usize) -> usize {
    (0..SUPERBLOCK.trailing_zeros()).fold(0, |all, bit| {
        all | ((x >> bit) & 1) << (2 * bit) | ((y >> bit) & 1) << (2 * bit + 1)
    })
}

impl Grid {
    pub fn new(columns: usize, rows: usize) -> Self {
        Self {
            columns,
            rows,
            cells: vec![Cell::default(); columns * rows],
        }
    }

    pub fn at(&self, x: usize, y: usize) -> &Cell {
        &self.cells[y * self.columns + x]
    }

    pub fn above(&self, x: usize, y: usize) -> Option<&Cell> {
        Some(self.at(x, y.checked_sub(1)?))
    }

    pub fn left(&self, x: usize, y: usize) -> Option<&Cell> {
        Some(self.at(x.checked_sub(1)?, y))
    }

    pub fn row(&mut self, y: usize, x: usize, count: usize) -> &mut [Cell] {
        &mut self.cells[y * self.columns + x..][..count]
    }

    /// Whether a unit is decided before the block that begins at `block`.
    fn is_before(&self, (x, y): (usize, usize), block: (usize, usize)) -> bool {
        let place = |x: usize, y: usize| (y / SUPERBLOCK, x / SUPERBLOCK, order(x, y));
        let row = y / SUPERBLOCK;
        // the row above is complete, and what is below belongs to a later one
        x < self.columns && y < self.rows && (row < block.1 / SUPERBLOCK || place(x, y) < place(block.0, block.1))
    }

    /// Whether the unit above and to the right of a part of a block is decided.
    pub fn has_right(&self, (x, y): (usize, usize), columns: usize, block: (usize, usize), shape: Shape) -> bool {
        let right = x + columns;
        if y > block.1 && right < block.0 + shape.columns() {
            return true;
        }
        y > 0 && self.is_before((right, y - 1), block)
    }

    /// The same for the one below and to the left.
    pub fn has_below(&self, (x, y): (usize, usize), rows: usize, block: (usize, usize), shape: Shape) -> bool {
        let below = y + rows;
        x == block.0 && x > 0 && (below < block.1 + shape.rows() || self.is_before((x - 1, below), block))
    }

    pub fn neighbours(&self, x: usize, y: usize) -> Neighbours<'_> {
        Neighbours {
            above: self.above(x, y),
            left: self.left(x, y),
        }
    }
}

/// The blocks above and to the left of the first unit of a block.
#[derive(Clone, Copy)]
pub struct Neighbours<'a> {
    pub above: Option<&'a Cell>,
    pub left: Option<&'a Cell>,
}

const fn compare(a: u8, b: u8) -> usize {
    if a < b {
        0
    } else if a == b {
        1
    } else {
        2
    }
}

/// How often the blocks around use every reference.
#[derive(Default)]
pub struct Uses([u8; 8]);

impl Uses {
    /// Contexts that compare the uses of some references with those of others.
    pub const fn is_later(&self) -> usize {
        let uses = &self.0;
        compare(uses[1] + uses[2] + uses[3] + uses[4], uses[5] + uses[6] + uses[7])
    }

    pub const fn second_half(&self) -> usize {
        compare(self.0[1] + self.0[2], self.0[3] + self.0[4])
    }

    pub const fn pair(&self, first: usize) -> usize {
        compare(self.0[first], self.0[first + 1])
    }

    pub const fn last_of_later(&self) -> usize {
        compare(self.0[5] + self.0[6], self.0[7])
    }

    pub const fn one_sided(&self) -> usize {
        compare(self.0[2], self.0[3] + self.0[4])
    }
}

impl<'a> Neighbours<'a> {
    pub fn iter(self) -> impl Iterator<Item = &'a Cell> {
        self.above.into_iter().chain(self.left)
    }

    fn count(self, is_counted: impl Fn(&Cell) -> bool) -> usize {
        self.iter().filter(|cell| is_counted(cell)).count()
    }

    pub fn skipped(self) -> usize {
        self.count(|cell| cell.is_skipped)
    }

    pub fn intra(self) -> usize {
        match (self.above, self.left) {
            (Some(_), Some(_)) => [0, 1, 3][self.count(Cell::is_intra)],
            _ => 2 * self.count(Cell::is_intra),
        }
    }

    pub fn uses(self) -> Uses {
        let mut uses = Uses::default();
        for reference in self.iter().flat_map(|cell| cell.refs) {
            uses.0[usize::from(reference)] += 1;
        }
        uses
    }

    /// The context of having two references.
    pub fn compound(self) -> usize {
        let not_forward = |cell: &Cell| usize::from(cell.is_intra() || cell.is_backward());
        match (self.above, self.left) {
            (Some(above), Some(left)) => match (above.is_compound(), left.is_compound()) {
                (true, true) => 4,
                (true, false) => 2 + not_forward(left),
                (false, true) => 2 + not_forward(above),
                (false, false) => usize::from(above.is_backward() != left.is_backward()),
            },
            (None, None) => 1,
            _ => self.iter().fold(0, |_, cell| {
                if cell.is_compound() {
                    3
                } else {
                    usize::from(cell.is_backward())
                }
            }),
        }
    }

    /// The context of two references on different sides.
    pub fn two_sided(self) -> usize {
        let (Some(above), Some(left)) = (self.above, self.left) else {
            return self
                .iter()
                .find(|cell| cell.is_compound())
                .map_or(2, |cell| 4 * usize::from(cell.is_one_sided()));
        };
        let is_same_side = usize::from(above.is_backward() == left.is_backward());
        match (above.is_intra(), left.is_intra()) {
            (true, true) => return 2,
            (false, false) => {}
            _ => {
                let cell = if above.is_intra() { left } else { above };
                return if cell.is_compound() {
                    1 + 2 * usize::from(cell.is_one_sided())
                } else {
                    2
                };
            }
        }
        match (above.is_compound(), left.is_compound()) {
            (false, false) => 1 + 2 * is_same_side,
            (true, true) => match (above.is_one_sided(), left.is_one_sided()) {
                (false, false) => 0,
                (true, true) => 3 + usize::from((above.refs[0] == FIRST_BACKWARD) == (left.refs[0] == FIRST_BACKWARD)),
                _ => 2,
            },
            _ => {
                let cell = if above.is_compound() { above } else { left };
                if cell.is_one_sided() { 3 + is_same_side } else { 1 }
            }
        }
    }

    /// The context of the filter of a block by those of the blocks with the same reference.
    pub fn filter(self, refs: [u8; 2]) -> usize {
        const NONE: u8 = 3;
        let of = |cell: Option<&Cell>| {
            cell.filter(|cell| !cell.is_intra() && cell.refs.contains(&refs[0]))
                .map_or(NONE, |cell| cell.filter)
        };
        let (above, left) = (of(self.above), of(self.left));
        let filter = match (above, left) {
            (a, b) if a == b => a,
            (NONE, one) | (one, NONE) => one,
            _ => NONE,
        };
        usize::from(filter) + if refs[1] == NO_REFERENCE { 0 } else { 4 }
    }
}
