//! The vectors that a block can take over from those around it, in the order of the specification (section 7.10.2). Adapted from rav1d.

use super::{
    grid::{Cell, Grid, NO_REFERENCE},
    motion::Vector,
    shape::Shape,
};

const MOST: usize = 8;
/// Added to the weight of vectors of blocks that touch this one.
pub const NEAREST_BONUS: i32 = 640;
const EIGHTHS_PER_UNIT: i32 = 32;
/// Units that vectors may point out of the picture beyond the block.
const OUTSIDE: i32 = 4;

#[derive(Clone, Copy, Default)]
pub struct Candidate {
    pub vectors: [Vector; 2],
    pub weight: i32,
}

pub struct Candidates {
    pub list: [Candidate; MOST],
    pub count: usize,
    /// Contexts of modes with one reference, by the kind of mode.
    pub is_new: usize,
    pub is_near: usize,
    /// The context of modes with two references.
    pub compound: usize,
}

impl Candidates {
    /// The context of going on to the candidate behind this one.
    pub fn further(&self, place: usize) -> usize {
        let is_near = |place: usize| self.list[place].weight >= NEAREST_BONUS;
        match (is_near(place), is_near(place + 1)) {
            (_, true) => 0,
            (true, false) => 1,
            (false, false) => 2,
        }
    }
}

/// Pictures that are shown after the one that is coded, by reference.
pub type Later = [bool; 8];

struct Search<'a> {
    grid: &'a Grid,
    refs: [u8; 2],
    place: (usize, usize),
    shape: Shape,
    list: [Candidate; MOST],
    count: usize,
}

#[derive(Default, Clone, Copy)]
struct Found {
    any: bool,
    new: bool,
}

/// Along which side of the block the units are.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Above,
    Left,
}

impl<'a> Search<'a> {
    fn add(&mut self, cell: &Cell, weight: i32, found: &mut Found) {
        if cell.is_intra() {
            return;
        }
        let vectors = if self.refs[1] == NO_REFERENCE {
            let Some(index) = cell.refs.iter().position(|&reference| reference == self.refs[0]) else {
                return;
            };
            [cell.vectors[index], Vector::default()]
        } else if cell.refs == self.refs {
            cell.vectors
        } else {
            return;
        };
        found.any = true;
        found.new |= cell.is_new;
        if let Some(known) = self.list[..self.count]
            .iter_mut()
            .find(|known| known.vectors == vectors)
        {
            known.weight += weight;
        } else if let Some(free) = self.list.get_mut(self.count) {
            *free = Candidate { vectors, weight };
            self.count += 1;
        }
    }

    /// Units of the block along a side, and those of them that are inside of the picture.
    fn length(&self, side: Side) -> (usize, usize) {
        let (length, rest) = match side {
            Side::Above => (self.shape.columns(), self.grid.columns - self.place.0),
            Side::Left => (self.shape.rows(), self.grid.rows - self.place.1),
        };
        (length, length.min(rest))
    }

    /// Goes along a line of units that starts at a position and tells how many lines, less one, the first block covers.
    fn scan(
        &mut self,
        side: Side,
        (x, y): (usize, usize),
        lines: usize,
        least_step: usize,
        found: &mut Found,
    ) -> usize {
        let grid = self.grid;
        let sides = |cell: &Cell| match side {
            Side::Above => (cell.shape.columns(), cell.shape.rows()),
            Side::Left => (cell.shape.rows(), cell.shape.columns()),
        };
        let (length, inside) = self.length(side);
        let step = if length >= 16 { 4 } else { least_step };
        let first = grid.at(x, y);
        let (along, across) = sides(first);
        if length <= along {
            let weight = if length == 1 { 2 } else { (2 * lines).min(across).max(2) };
            self.add(first, (step.max(length) * weight) as i32, found);
            return weight / 2;
        }
        let mut position = 0;
        while position < inside {
            let cell = match side {
                Side::Above => grid.at(x + position, y),
                Side::Left => grid.at(x, y + position),
            };
            let covered = step.max(sides(cell).0);
            self.add(cell, 2 * covered as i32, found);
            position += covered;
        }
        1
    }

    /// Blocks along both sides, whose vectors help when there are too few with the same references.
    fn around(&self) -> Vec<&'a Cell> {
        let grid = self.grid;
        let (x, y) = self.place;
        let shorter = self.length(Side::Above).1.min(self.length(Side::Left).1);
        let mut cells = Vec::new();
        let mut position = 0;
        while y > 0 && position < shorter {
            let cell = grid.at(x + position, y - 1);
            position += cell.shape.columns();
            cells.push(cell);
        }
        position = 0;
        while x > 0 && position < shorter {
            let cell = grid.at(x - 1, y + position);
            position += cell.shape.rows();
            cells.push(cell);
        }
        cells
    }

    fn fill_single(&mut self, later: Later) {
        let own = later[usize::from(self.refs[0])];
        for cell in self.around() {
            if self.count >= 2 {
                break;
            }
            for (&reference, &vector) in cell.refs.iter().zip(&cell.vectors) {
                if reference == NO_REFERENCE {
                    break;
                }
                let vector = turned(vector, own != later[usize::from(reference)]);
                if self.list[..self.count].iter().all(|known| known.vectors[0] != vector) {
                    self.list[self.count] = Candidate {
                        vectors: [vector, Vector::default()],
                        weight: 2,
                    };
                    self.count += 1;
                }
            }
        }
    }

    fn fill_compound(&mut self, later: Later) {
        if self.count >= 2 {
            return;
        }
        // for each of the two references: vectors into the same picture and into others
        let mut same = [[Vector::default(); 2]; 2];
        let mut other = same;
        let (mut same_count, mut other_count) = ([0; 2], [0; 2]);
        for cell in self.around() {
            for (&reference, &vector) in cell.refs.iter().zip(&cell.vectors) {
                if reference == NO_REFERENCE {
                    break;
                }
                let own = self.refs.iter().position(|&own| own == reference);
                for index in 0..2 {
                    if own == Some(index) {
                        if let Some(free) = same[index].get_mut(same_count[index]) {
                            *free = vector;
                            same_count[index] += 1;
                        }
                    } else if let Some(free) = other[index].get_mut(other_count[index]) {
                        let is_turned = later[usize::from(self.refs[index])] != later[usize::from(reference)];
                        *free = turned(vector, is_turned);
                        other_count[index] += 1;
                    }
                }
            }
        }
        let mut merged = [Candidate::default(); 2];
        for index in 0..2 {
            let known = same[index][..same_count[index]].iter();
            for (to, &vector) in merged.iter_mut().zip(known.chain(&other[index][..other_count[index]])) {
                to.vectors[index] = vector;
            }
        }
        for candidate in &mut merged {
            candidate.weight = 2;
        }
        if self.count == 0 {
            self.list[..2].copy_from_slice(&merged);
        } else {
            self.list[1] = merged[usize::from(self.list[0].vectors == merged[0].vectors)];
        }
        self.count = 2;
    }

    fn limit(&mut self) {
        let (x, y) = (self.place.0 as i32, self.place.1 as i32);
        let (columns, rows) = (self.shape.columns() as i32, self.shape.rows() as i32);
        let across = -(x + columns + OUTSIDE)..=self.grid.columns as i32 - x + OUTSIDE;
        let down = -(y + rows + OUTSIDE)..=self.grid.rows as i32 - y + OUTSIDE;
        for vector in self.list[..self.count].iter_mut().flat_map(|known| &mut known.vectors) {
            vector.x = vector
                .x
                .clamp(across.start() * EIGHTHS_PER_UNIT, across.end() * EIGHTHS_PER_UNIT);
            vector.y = vector
                .y
                .clamp(down.start() * EIGHTHS_PER_UNIT, down.end() * EIGHTHS_PER_UNIT);
        }
    }
}

fn turned(vector: Vector, is_turned: bool) -> Vector {
    if is_turned {
        Vector::default().minus(vector)
    } else {
        vector
    }
}

/// What a block at `place` (in units) can take over for the given references.
pub fn find(grid: &Grid, place: (usize, usize), shape: Shape, refs: [u8; 2], later: Later) -> Candidates {
    let (x, y) = place;
    let mut search = Search {
        grid,
        refs,
        place,
        shape,
        list: [Candidate::default(); MOST],
        count: 0,
    };
    let (mut rows, mut columns) = (Found::default(), Found::default());
    // lines that may be looked at, and those that are done
    let most = |position: usize, across: usize| position.div_ceil(2).min(2 + usize::from(across > 1));
    let (most_rows, most_columns) = (most(y, shape.rows()), most(x, shape.columns()));
    let mut done_rows = (y > 0).then(|| search.scan(Side::Above, (x, y.saturating_sub(1)), most_rows, 1, &mut rows));
    let mut done_columns =
        (x > 0).then(|| search.scan(Side::Left, (x.saturating_sub(1), y), most_columns, 1, &mut columns));
    if y > 0 && x + shape.columns() < grid.columns && grid.has_right(place, shape.columns(), place, shape) {
        search.add(grid.at(x + shape.columns(), y - 1), 4, &mut rows);
    }
    let nearest_matches = usize::from(rows.any) + usize::from(columns.any);
    let has_new = usize::from(rows.new || columns.new);
    let nearest = search.count;
    for known in &mut search.list[..nearest] {
        known.weight += NEAREST_BONUS;
    }
    if x > 0 && y > 0 {
        search.add(grid.at(x - 1, y - 1), 4, &mut rows);
    }
    for line in 2..=3 {
        if let Some(done) = done_rows.as_mut().filter(|done| line > **done && line <= most_rows) {
            let from = (x | 1, (y + 1 - 2 * line) | 1);
            *done += search.scan(Side::Above, from, 1 + most_rows - line, 2, &mut rows);
        }
        if let Some(done) = done_columns
            .as_mut()
            .filter(|done| line > **done && line <= most_columns)
        {
            let from = ((x + 1 - 2 * line) | 1, y | 1);
            *done += search.scan(Side::Left, from, 1 + most_columns - line, 2, &mut columns);
        }
    }
    let matches = usize::from(rows.any) + usize::from(columns.any);
    let (is_near, is_new) = match nearest_matches {
        0 => (matches.min(2), usize::from(matches > 0)),
        1 => ((3 * matches).min(4), 3 - has_new),
        _ => (5, 5 - has_new),
    };
    let count = search.count;
    search.list[..nearest].sort_by_key(|known| -known.weight);
    search.list[nearest..count].sort_by_key(|known| -known.weight);
    if refs[1] == NO_REFERENCE {
        search.fill_single(later);
    } else {
        search.fill_compound(later);
    }
    search.limit();
    Candidates {
        list: search.list,
        count: search.count,
        is_new,
        is_near,
        compound: match is_near / 2 {
            0 => is_new.min(1),
            1 => 1 + is_new.min(3),
            _ => (3 + is_new).clamp(4, 7),
        },
    }
}
