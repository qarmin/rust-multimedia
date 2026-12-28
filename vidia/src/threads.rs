//! Threads that all operations of a program share.

use std::{
    iter::Peekable,
    num::NonZero,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicIsize, AtomicUsize, Ordering::Relaxed},
    },
    thread::{self, Scope},
};

/// How many threads may work at the same time. Clones share them: when several files are worked on side by side with
/// clones of one `Threads`, the last ones get the threads of those that are done.
///
/// ```
/// let threads = vidia::Threads::new(4);
/// let sum = std::sync::atomic::AtomicU32::new(0);
/// threads.run(1..=10, |number| {
///     // may use `threads` for its own work as well
///     sum.fetch_add(number, std::sync::atomic::Ordering::Relaxed);
/// });
/// assert_eq!(sum.into_inner(), 55);
/// ```
#[derive(Debug, Clone)]
pub struct Threads {
    /// Those nobody uses. Less than zero for the moment in which a thread that lent its place takes it back.
    free: Arc<AtomicIsize>,
}

fn available() -> usize {
    thread::available_parallelism().map_or(1, NonZero::get)
}

impl Default for Threads {
    /// One thread, the one that calls.
    fn default() -> Self {
        Self::new(1)
    }
}

/// Places of threads that go back when it is dropped.
pub(crate) struct Borrowed {
    free: Arc<AtomicIsize>,
    pub(crate) count: usize,
}

impl Borrowed {
    /// Those that may work, with the one that calls.
    pub(crate) const fn with_own(&self) -> usize {
        self.count + 1
    }
}

impl Drop for Borrowed {
    fn drop(&mut self) {
        self.free.fetch_add(self.count.cast_signed(), Relaxed);
    }
}

/// Threads for work that can use more of them at any time: takes those that become free.
#[cfg(feature = "check")]
pub(crate) struct Team<'a> {
    pool: &'a Threads,
    helpers: Mutex<Vec<Borrowed>>,
    size: AtomicUsize,
}

#[cfg(feature = "check")]
impl<'a> Team<'a> {
    pub(crate) fn new(pool: &'a Threads) -> Self {
        let team = Self {
            pool,
            helpers: Mutex::default(),
            size: AtomicUsize::new(1),
        };
        team.grown();
        team
    }

    /// How many threads it has, with those that just became free.
    pub(crate) fn grown(&self) -> usize {
        if self.pool.free() > 0 {
            let mut helpers = self.helpers.lock().unwrap_or_else(PoisonError::into_inner);
            let more = self.pool.borrow(available().saturating_sub(self.size.load(Relaxed)));
            self.size.fetch_add(more.count, Relaxed);
            if more.count > 0 {
                helpers.push(more);
            }
        }
        self.size.load(Relaxed)
    }
}

struct Work<'a, I: Iterator, W> {
    threads: &'a Threads,
    items: Mutex<Peekable<I>>,
    side_by_side: AtomicUsize,
    most: usize,
    work: W,
}

impl Threads {
    /// The thread that calls counts as one of them.
    pub fn new(count: usize) -> Self {
        Self {
            free: Arc::new(AtomicIsize::new(count.max(1).cast_signed() - 1)),
        }
    }

    /// As many as the computer has.
    pub fn of_computer() -> Self {
        Self::new(available())
    }

    /// Does the work for every item, side by side as far as threads are free, and returns after the last one. While the
    /// work goes on it takes threads that become free.
    pub fn run<T>(&self, items: impl IntoIterator<Item = T, IntoIter: Send>, work: impl Fn(T) + Sync)
    where
        T: Send,
    {
        self.run_at_most(usize::MAX, items, work);
    }

    /// The same with a bound for the number of items worked on at the same time.
    pub(crate) fn run_at_most<T>(
        &self,
        most: usize,
        items: impl IntoIterator<Item = T, IntoIter: Send>,
        work: impl Fn(T) + Sync,
    ) where
        T: Send,
    {
        let shared = Work {
            threads: self,
            items: Mutex::new(items.into_iter().peekable()),
            side_by_side: AtomicUsize::new(1),
            most,
            work,
        };
        thread::scope(|scope| {
            shared.help(scope);
            // this thread only waits from here on
            self.free.fetch_add(1, Relaxed);
        });
        self.free.fetch_sub(1, Relaxed);
    }

    pub(crate) fn free(&self) -> usize {
        self.free.load(Relaxed).max(0).cast_unsigned()
    }

    /// All free ones, for work whose threads are counted once at its start.
    #[cfg(any(feature = "repair", feature = "transcode", feature = "quality"))]
    pub(crate) fn borrow_all(&self) -> Borrowed {
        self.borrow(available() - 1)
    }

    /// Up to this many of the free ones.
    pub(crate) fn borrow(&self, wanted: usize) -> Borrowed {
        let wanted = isize::try_from(wanted).unwrap_or(isize::MAX);
        let taken = |free: isize| wanted.min(free).max(0);
        let before = self.free.try_update(Relaxed, Relaxed, |free| Some(free - taken(free)));
        Borrowed {
            free: Arc::clone(&self.free),
            count: taken(before.unwrap_or(0)).cast_unsigned(),
        }
    }
}

impl<I, W> Work<'_, I, W>
where
    I: Iterator<Item: Send> + Send,
    W: Fn(I::Item) + Sync,
{
    fn help<'scope>(&'scope self, scope: &'scope Scope<'scope, '_>) {
        loop {
            let (item, has_more) = {
                let mut items = self.items.lock().unwrap_or_else(PoisonError::into_inner);
                (items.next(), items.peek().is_some())
            };
            let Some(item) = item else { return };
            if has_more && self.side_by_side.load(Relaxed) < self.most {
                let place = self.threads.borrow(1);
                if place.count > 0 {
                    self.side_by_side.fetch_add(1, Relaxed);
                    scope.spawn(move || {
                        let _place = place;
                        self.help(scope);
                        self.side_by_side.fetch_sub(1, Relaxed);
                    });
                }
            }
            (self.work)(item);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::atomic::AtomicU64, time::Duration};

    use super::*;

    #[test]
    #[cfg(feature = "check")]
    fn a_team_takes_threads_that_become_free() {
        let threads = Threads::new(2);
        let elsewhere = threads.borrow(1);
        let team = Team::new(&threads);
        assert_eq!(team.grown(), 1);
        drop(elsewhere);
        assert_eq!(team.grown(), available().min(2));
        drop(team);
        assert_eq!(threads.free(), 1);
    }

    #[test]
    fn nested_work_never_uses_more_threads() {
        const COUNT: usize = 4;
        let threads = Threads::new(COUNT);
        let (busy, most, sum) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicU64::new(0));
        threads.run(0..5_u64, |outer| {
            threads.run_at_most(2, 0..7_u64, |inner| {
                most.fetch_max(busy.fetch_add(1, Relaxed) + 1, Relaxed);
                thread::sleep(Duration::from_millis(1));
                sum.fetch_add(outer * 7 + inner, Relaxed);
                busy.fetch_sub(1, Relaxed);
            });
        });
        assert_eq!(sum.into_inner(), (0..35).sum::<u64>());
        assert!((2..=COUNT + 1).contains(&most.into_inner()));
        assert_eq!(threads.free.load(Relaxed), COUNT.cast_signed() - 1);
        assert_eq!(threads.borrow(10).count, COUNT - 1);
    }

    #[test]
    fn one_thread_works_in_order() {
        let order = Mutex::new(Vec::new());
        Threads::default().run([3, 1, 2], |item| order.lock().unwrap().push(item));
        assert_eq!(order.into_inner().unwrap(), [3, 1, 2]);
    }
}
