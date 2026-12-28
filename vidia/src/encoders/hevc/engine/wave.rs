//! The decisions of a picture, coding tree by coding tree. Rows follow each other two trees apart, on several threads, and every row starts with
//! the context states that the row above had after two trees, so the result does not depend on the number of threads.

use std::{
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use crate::encoders::hevc::engine::{
    analysis::Snap,
    cabac::Estimate,
    frame::{CTB_LOG2, CuData, Frame},
    pixel::Pixel,
    syntax,
};

const CTB: usize = 1 << CTB_LOG2;
/// How many trees a row stays behind the one above it.
const HEAD_START: usize = 2;

struct Tree<S> {
    units: Vec<CuData>,
    state: Snap<S>,
}

pub struct Wave<S> {
    cols: usize,
    rows: usize,
    /// The context states at the start of the slice.
    first: Estimate,
    /// Nothing in place of a tree tells that its thread panicked.
    trees: Vec<OnceLock<Option<Tree<S>>>>,
    /// The context states with which the row below starts.
    states: Vec<OnceLock<Option<Estimate>>>,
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
            let Wave {
                cols, trees, states, ..
            } = self.wave;
            states[self.row].get_or_init(|| None);
            for tree in &trees[self.row * cols..][..*cols] {
                tree.get_or_init(|| None);
            }
        }
    }
}

fn wait_for<T>(place: &OnceLock<Option<T>>) -> &T {
    place.wait().as_ref().expect("no other thread panicked")
}

impl<S: Pixel> Wave<S> {
    pub fn new(width: usize, height: usize, first: Estimate) -> Self {
        let (cols, rows) = (width.div_ceil(CTB), height.div_ceil(CTB));
        Self {
            cols,
            rows,
            first,
            trees: (0..cols * rows).map(|_| OnceLock::new()).collect(),
            states: (0..rows).map(|_| OnceLock::new()).collect(),
            next: AtomicUsize::new(0),
        }
    }

    /// Threads that find something to do at the same time.
    pub fn most_threads(&self) -> usize {
        self.rows.min(self.cols.div_ceil(HEAD_START))
    }

    /// Whether there are rows that no thread has taken yet.
    pub fn has_rows(&self) -> bool {
        self.next.load(Ordering::Relaxed) < self.rows
    }

    fn decide_row(&self, frame: &mut Frame<S>, row: usize) {
        let _guard = RowGuard { wave: self, row };
        let start = row
            .checked_sub(1)
            .map_or(&self.first, |above| wait_for(&self.states[above]));
        frame.rate = Some(start.restarted());
        for col in 0..self.cols {
            if let Some(above) = row.checked_sub(1) {
                let wanted = if col == 0 {
                    0..HEAD_START
                } else {
                    col + 1..col + HEAD_START
                };
                for col in wanted.start..wanted.end.min(self.cols) {
                    frame.restore(&wait_for(&self.trees[above * self.cols + col]).state);
                }
            }
            let (x, y) = (col * CTB, row * CTB);
            // nothing may depend on the trees that this thread happened to decide before
            frame.hints = Default::default();
            let units = frame.analyze_cu(x, y, CTB_LOG2).units;
            let mut rate = frame.rate.take().expect("rate model");
            syntax::write_ctu(&mut rate, frame, x, y, &units);
            if col + 1 == HEAD_START.min(self.cols) {
                self.states[row].get_or_init(|| Some(rate.restarted()));
            }
            frame.rate = Some(rate);
            let state = frame.save(x, y, CTB);
            self.trees[row * self.cols + col].get_or_init(|| Some(Tree { units, state }));
        }
    }

    /// Decides rows until all are taken. They are handed out in order, so the one that a row waits for is always under way.
    pub fn work(&self, frame: &mut Frame<S>) {
        loop {
            let row = self.next.fetch_add(1, Ordering::Relaxed);
            if row >= self.rows {
                break;
            }
            self.decide_row(frame, row);
        }
    }

    /// Waits for the trees of all threads and leaves their samples in the picture.
    pub fn collect(&self, frame: &mut Frame<S>) {
        for tree in &self.trees {
            frame.restore(&wait_for(tree).state);
        }
    }

    /// The units of every tree with its column and row, once all are decided.
    pub fn trees(&self) -> impl Iterator<Item = ((usize, usize), &[CuData])> {
        let place = |index| (index % self.cols, index / self.cols);
        let units = self.trees.iter().map(|tree| wait_for(tree).units.as_slice());
        units.enumerate().map(move |(index, units)| (place(index), units))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::hevc::engine::cabac::Cabac;

    #[test]
    #[should_panic(expected = "no other thread panicked")]
    fn a_panic_releases_those_that_wait() {
        let wave = Wave::<u8>::new(CTB, CTB, Cabac::new(Vec::new(), 30, 0).estimate());
        thread::scope(|scope| {
            let failing = scope.spawn(|| {
                let _guard = RowGuard { wave: &wave, row: 0 };
                panic!("on purpose");
            });
            assert!(failing.join().is_err());
        });
        wave.trees().for_each(drop);
    }
}
