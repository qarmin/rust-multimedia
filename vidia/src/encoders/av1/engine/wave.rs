//! The decisions of a picture, superblock by superblock. Rows follow each other two superblocks apart, on several threads, and every row starts
//! with the probabilities that the row above had after two superblocks, so the result does not depend on the number of threads.

use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use super::{
    block::{Coder, Task},
    cdf::CdfContext,
    evaluate::Hints,
    grid::{Cell, Grid, SUPERBLOCK},
    levels::LevelPrices,
    picture::{Plane, Planes},
    pixel::Pixel,
    search::VectorPrices,
    symbols::{Record, Recorder},
    syntax::LARGEST_SIDE,
};

/// How many superblocks a row stays behind the one above it.
const HEAD_START: usize = 2;

/// A decided superblock.
struct Done<S> {
    record: Record,
    /// Of all planes, one after the other.
    samples: Vec<S>,
    cells: Vec<Cell>,
}

/// A part of the picture in units.
#[derive(Clone, Copy)]
struct Square {
    x: usize,
    y: usize,
    columns: usize,
    rows: usize,
}

impl Square {
    /// The rows of all planes as places in them.
    fn lines<'a, S>(
        &self,
        planes: &'a Planes<S>,
    ) -> impl Iterator<Item = (usize, std::ops::Range<usize>)> + use<'a, S> {
        let square = *self;
        planes.iter().enumerate().flat_map(move |(index, plane)| {
            let scale = if index > 0 { 2 } else { 4 };
            let (x, columns) = (scale * square.x, scale * square.columns);
            (scale * square.y..scale * (square.y + square.rows)).map(move |y| {
                let start = y * plane.w + x;
                (index, start..start + columns)
            })
        })
    }
}

fn save<S: Pixel>(recon: &Planes<S>, grid: &mut Grid, square: Square) -> (Vec<S>, Vec<Cell>) {
    let mut samples = Vec::with_capacity(24 * square.columns * square.rows);
    for (plane, place) in square.lines(recon) {
        samples.extend_from_slice(&recon[plane].data[place]);
    }
    let mut cells = Vec::with_capacity(square.columns * square.rows);
    for y in square.y..square.y + square.rows {
        cells.extend_from_slice(grid.row(y, square.x, square.columns));
    }
    (samples, cells)
}

fn restore<S: Pixel>(recon: &mut Planes<S>, grid: &mut Grid, square: Square, done: &Done<S>) {
    let mut rest = &done.samples[..];
    let lines: Vec<_> = square.lines(recon).collect();
    for (plane, place) in lines {
        let (line, behind) = rest.split_at(place.len());
        recon[plane].data[place].copy_from_slice(line);
        rest = behind;
    }
    for (y, cells) in (square.y..).zip(done.cells.chunks_exact(square.columns)) {
        grid.row(y, square.x, square.columns).copy_from_slice(cells);
    }
}

/// The superblocks of a picture, decided or not yet.
pub struct Wave<S> {
    /// Size of the picture in units.
    size: (usize, usize),
    columns: usize,
    rows: usize,
    first: Arc<CdfContext>,
    /// Nothing in place of a superblock tells that its thread panicked.
    squares: Vec<OnceLock<Option<Done<S>>>>,
    /// The probabilities with which the row below starts.
    states: Vec<OnceLock<Option<Box<CdfContext>>>>,
    next: AtomicUsize,
}

/// Releases the threads that wait for a row when the one that decides it panics; they panic in turn instead of waiting for ever.
struct RowGuard<'a, S> {
    wave: &'a Wave<S>,
    row: usize,
}

impl<S> Drop for RowGuard<'_, S> {
    fn drop(&mut self) {
        if thread::panicking() {
            self.wave.states[self.row].get_or_init(|| None);
            for square in &self.wave.squares[self.row * self.wave.columns..][..self.wave.columns] {
                square.get_or_init(|| None);
            }
        }
    }
}

fn wait_for<T>(place: &OnceLock<Option<T>>) -> &T {
    place.wait().as_ref().expect("no other thread panicked")
}

/// All decisions of a picture and its samples before they are filtered.
pub struct Decided<'a, S> {
    pub records: Vec<&'a Record>,
    pub recon: Planes<S>,
    pub grid: Grid,
}

impl<S: Pixel> Wave<S> {
    /// For a picture of a size in units.
    pub fn new(size: (usize, usize), first: Arc<CdfContext>) -> Self {
        let (columns, rows) = (size.0.div_ceil(SUPERBLOCK), size.1.div_ceil(SUPERBLOCK));
        Self {
            size,
            columns,
            rows,
            first,
            squares: (0..columns * rows).map(|_| OnceLock::new()).collect(),
            states: (0..rows).map(|_| OnceLock::new()).collect(),
            next: AtomicUsize::new(0),
        }
    }

    fn square(&self, column: usize, row: usize) -> Square {
        let (x, y) = (column * SUPERBLOCK, row * SUPERBLOCK);
        Square {
            x,
            y,
            columns: SUPERBLOCK.min(self.size.0 - x),
            rows: SUPERBLOCK.min(self.size.1 - y),
        }
    }

    /// Planes and a grid without anything in them.
    fn blank(&self) -> (Planes<S>, Grid) {
        let (width, height) = (4 * self.size.0, 4 * self.size.1);
        let plane = |plane| {
            let shift = usize::from(plane > 0);
            Plane::new(width >> shift, height >> shift)
        };
        (std::array::from_fn(plane), Grid::new(self.size.0, self.size.1))
    }

    fn coder<'a>(&self, task: &'a Task<'a, S>) -> Coder<'a, S> {
        let mut cdf = Box::new((*self.first).clone());
        let (recon, grid) = self.blank();
        Coder {
            task,
            recon,
            grid,
            prices: Box::new(LevelPrices::new(&mut cdf)),
            vectors: VectorPrices::new(&mut cdf),
            cdf,
            room: Box::default(),
        }
    }

    /// What `spare` holds means nothing.
    fn decide_row(&self, coder: &mut Coder<S>, spare: &mut Box<CdfContext>, row: usize) {
        let _guard = RowGuard { wave: self, row };
        if let Some(above) = row.checked_sub(1) {
            coder.cdf.clone_from(wait_for(&self.states[above]));
        }
        coder.vectors = VectorPrices::new(&mut coder.cdf);
        for column in 0..self.columns {
            if let Some(above) = row.checked_sub(1) {
                let wanted = if column == 0 { 0 } else { column + HEAD_START - 1 }..column + HEAD_START;
                for column in wanted.start..wanted.end.min(self.columns) {
                    let done = wait_for(&self.squares[above * self.columns + column]);
                    restore(&mut coder.recon, &mut coder.grid, self.square(column, above), done);
                }
            }
            let square = self.square(column, row);
            *coder.prices = LevelPrices::new(&mut coder.cdf);
            let (_, tree) = coder
                .plan((square.x, square.y), LARGEST_SIDE, Hints::default(), f32::INFINITY)
                .expect("some division has a cost");
            spare.clone_from(&coder.cdf);
            let mut recorder = Recorder::new(spare);
            let root = (square.x, square.y, LARGEST_SIDE);
            coder.write(&mut recorder, spare, root, &tree, &mut false);
            std::mem::swap(&mut coder.cdf, spare);
            if column + 1 == HEAD_START.min(self.columns) {
                self.states[row].get_or_init(|| Some(coder.cdf.clone()));
            }
            let (samples, cells) = save(&coder.recon, &mut coder.grid, square);
            self.squares[row * self.columns + column].get_or_init(|| {
                Some(Done {
                    record: recorder.finish(),
                    samples,
                    cells,
                })
            });
        }
    }

    /// Whether one thread more than these finds something to do.
    pub fn has_room(&self, threads: usize) -> bool {
        threads < self.rows.min(self.columns.div_ceil(HEAD_START)) && self.next.load(Ordering::Relaxed) < self.rows
    }

    /// Decides rows until all are taken. They are handed out in order, so the one that a row waits for is always under way.
    pub fn work(&self, task: &Task<S>) {
        let next = || Some(self.next.fetch_add(1, Ordering::Relaxed)).filter(|&row| row < self.rows);
        let Some(first) = next() else {
            return;
        };
        let mut coder = self.coder(task);
        let mut spare = coder.cdf.clone();
        for row in std::iter::once(first).chain(std::iter::from_fn(next)) {
            self.decide_row(&mut coder, &mut spare, row);
        }
    }

    /// Everything that was decided, as soon as the other threads have finished their rows.
    pub fn decided(&self) -> Decided<'_, S> {
        let (mut recon, mut grid) = self.blank();
        let records = self.squares.iter().enumerate().map(|(index, done)| {
            let done = wait_for(done);
            let square = self.square(index % self.columns, index / self.columns);
            restore(&mut recon, &mut grid, square, done);
            &done.record
        });
        let records = records.collect();
        Decided { records, recon, grid }
    }
}
