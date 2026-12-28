//! Pictures that depend on each other, coded on several threads: any whose references are there, and the rows inside of them. What comes out is
//! the same for every number of threads.

use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread,
};

/// Pictures in the order of coding. Each goes through `open`, `work` (several threads at once), `finish` and `write`.
pub trait Pictures: Sync {
    /// A picture whose rows are being decided.
    type Open: Send + Sync;
    /// What others that are predicted from it need, and what is left to write.
    type Decided: Send + Sync;
    type Written: Send;

    fn count(&self) -> usize;
    /// The pictures that one is predicted from, all of them in front of it.
    fn needs(&self, picture: usize) -> Vec<usize>;
    /// The lowest come first, as many others wait for them.
    fn rank(&self, picture: usize) -> usize;
    /// `needed` are the pictures that `needs` names.
    fn open(&self, picture: usize, needed: Vec<Arc<Self::Decided>>) -> Self::Open;
    /// Decides rows until all are taken.
    fn work(&self, picture: usize, open: &Self::Open);
    /// Whether one thread more than these finds something to do.
    fn has_room(&self, open: &Self::Open, threads: usize) -> bool;
    /// Called once all rows are taken, waits for those of the other threads. So many `threads` have nothing else to do at the moment.
    fn finish(&self, picture: usize, open: &Self::Open, threads: usize) -> Self::Decided;
    /// Others may be predicted from the picture already.
    fn write(&self, picture: usize, open: &Self::Open, decided: &Self::Decided) -> Self::Written;
}

/// What became of a picture.
pub struct Coded<P: Pictures> {
    pub decided: Arc<P::Decided>,
    pub written: P::Written,
}

struct Active<P: Pictures> {
    picture: usize,
    open: P::Open,
}

struct Board<P: Pictures> {
    is_started: Vec<bool>,
    decided: Vec<Option<Arc<P::Decided>>>,
    written: Vec<Option<P::Written>>,
    /// Pictures whose rows are being decided, each with the number of threads at work.
    active: Vec<(Arc<Active<P>>, usize)>,
    /// Threads that wait for something to do.
    idle: usize,
    has_failed: bool,
}

struct Crew<'a, P: Pictures> {
    pictures: &'a P,
    needs: Vec<Vec<usize>>,
    board: Mutex<Board<P>>,
    changed: Condvar,
}

/// Lets the other threads stop when one panics, as they would wait for its picture for ever.
struct Alarm<'c, 'a, P: Pictures>(&'c Crew<'a, P>);

impl<P: Pictures> Drop for Alarm<'_, '_, P> {
    fn drop(&mut self) {
        if thread::panicking() {
            self.0.update(|board| board.has_failed = true);
        }
    }
}

impl<P: Pictures> Crew<'_, P> {
    fn board(&self) -> MutexGuard<'_, Board<P>> {
        self.board.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, change: impl FnOnce(&mut Board<P>)) {
        change(&mut self.board());
        self.changed.notify_all();
    }

    fn work(&self) {
        let _alarm = Alarm(self);
        let mut board = self.board();
        while !board.has_failed && board.written.iter().any(Option::is_none) {
            if let Some((picture, needed)) = self.next_picture(&board) {
                board.is_started[picture] = true;
                drop(board);
                let open = self.pictures.open(picture, needed);
                let active = Arc::new(Active { picture, open });
                self.update(|board| board.active.push((Arc::clone(&active), 1)));
                self.code(&active);
            } else if let Some(active) = self.join(&mut board) {
                drop(board);
                self.pictures.work(active.picture, &active.open);
            } else {
                board.idle += 1;
                board = self.changed.wait(board).unwrap_or_else(PoisonError::into_inner);
                board.idle -= 1;
                continue;
            }
            board = self.board();
        }
    }

    /// The most urgent picture whose references are there.
    fn next_picture(&self, board: &Board<P>) -> Option<(usize, Vec<Arc<P::Decided>>)> {
        let waiting = (0..self.needs.len()).filter(|&picture| !board.is_started[picture]);
        let ready = waiting.filter_map(|picture| {
            let needed = self.needs[picture].iter().map(|&needed| board.decided[needed].clone());
            Some((picture, needed.collect::<Option<Vec<_>>>()?))
        });
        ready.min_by_key(|&(picture, _)| (self.pictures.rank(picture), picture))
    }

    /// A picture that has rows for one more thread.
    fn join(&self, board: &mut Board<P>) -> Option<Arc<Active<P>>> {
        let with_room = board.active.iter_mut();
        let with_room = with_room.filter(|(active, threads)| self.pictures.has_room(&active.open, *threads));
        let (active, threads) =
            with_room.min_by_key(|(active, _)| (self.pictures.rank(active.picture), active.picture))?;
        *threads += 1;
        Some(Arc::clone(active))
    }

    fn code(&self, active: &Arc<Active<P>>) {
        let Active { picture, open } = &**active;
        self.pictures.work(*picture, open);
        // all rows are taken, so nobody has to find it any more
        let idle = {
            let mut board = self.board();
            board.active.retain(|(other, _)| !Arc::ptr_eq(other, active));
            board.idle
        };
        let decided = Arc::new(self.pictures.finish(*picture, open, idle + 1));
        self.update(|board| board.decided[*picture] = Some(Arc::clone(&decided)));
        let written = self.pictures.write(*picture, open, &decided);
        self.update(|board| board.written[*picture] = Some(written));
    }
}

/// Codes all pictures.
pub fn run<P: Pictures>(pictures: &P, threads: usize) -> Vec<Coded<P>> {
    let count = pictures.count();
    let crew = Crew {
        pictures,
        needs: (0..count).map(|picture| pictures.needs(picture)).collect(),
        board: Mutex::new(Board {
            is_started: vec![false; count],
            decided: (0..count).map(|_| None).collect(),
            written: (0..count).map(|_| None).collect(),
            active: Vec::new(),
            idle: 0,
            has_failed: false,
        }),
        changed: Condvar::new(),
    };
    thread::scope(|scope| {
        for _ in 1..threads {
            scope.spawn(|| crew.work());
        }
        crew.work();
    });
    let board = crew.board.into_inner().unwrap_or_else(PoisonError::into_inner);
    let coded = board.decided.into_iter().zip(board.written);
    coded
        .map(|(decided, written)| Coded {
            decided: decided.expect("all pictures are decided"),
            written: written.expect("all pictures are written"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const ROWS: usize = 5;

    /// Every picture is the sum of its rows and of what it needs.
    struct Sums(Vec<Vec<usize>>);

    struct Open {
        needed: usize,
        next: AtomicUsize,
        sum: AtomicUsize,
        done: AtomicUsize,
    }

    impl Pictures for Sums {
        type Open = Open;
        type Decided = usize;
        type Written = String;

        fn count(&self) -> usize {
            self.0.len()
        }

        fn needs(&self, picture: usize) -> Vec<usize> {
            self.0[picture].clone()
        }

        fn rank(&self, picture: usize) -> usize {
            picture % 2
        }

        fn open(&self, _: usize, needed: Vec<Arc<usize>>) -> Open {
            Open {
                needed: needed.iter().map(|needed| **needed).sum(),
                next: AtomicUsize::new(0),
                sum: AtomicUsize::new(0),
                done: AtomicUsize::new(0),
            }
        }

        fn work(&self, _: usize, open: &Open) {
            loop {
                let row = open.next.fetch_add(1, Ordering::SeqCst);
                if row >= ROWS {
                    break;
                }
                open.sum.fetch_add(row, Ordering::SeqCst);
                open.done.fetch_add(1, Ordering::SeqCst);
            }
        }

        fn has_room(&self, open: &Open, threads: usize) -> bool {
            threads < ROWS && open.next.load(Ordering::SeqCst) < ROWS
        }

        fn finish(&self, _: usize, open: &Open, _: usize) -> usize {
            while open.done.load(Ordering::SeqCst) < ROWS {
                thread::yield_now();
            }
            open.needed + open.sum.load(Ordering::SeqCst)
        }

        fn write(&self, picture: usize, _: &Open, decided: &usize) -> String {
            format!("{picture}: {decided}")
        }
    }

    #[test]
    fn pictures_wait_for_what_they_need() {
        let sums = Sums(vec![vec![], vec![0], vec![0, 1], vec![2], vec![1], vec![]]);
        for threads in [0, 1, 2, 7] {
            let written: Vec<_> = run(&sums, threads).into_iter().map(|coded| coded.written).collect();
            assert_eq!(written, ["0: 10", "1: 20", "2: 40", "3: 50", "4: 30", "5: 10"]);
        }
    }
}
