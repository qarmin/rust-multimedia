//! Rows that one thread writes while others already read the finished ones.

use std::{
    cell::UnsafeCell,
    ops::Range,
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
};

pub struct SharedRows<T> {
    cells: Box<[UnsafeCell<T>]>,
    stride: usize,
    /// Rows below this number are never written again.
    ready: AtomicUsize,
    waiting: AtomicUsize,
    lock: Mutex<()>,
    changed: Condvar,
}

// SAFETY: cells of rows from `ready` on are only accessed by the one `RowsWriter`, all others are only read. `ready`
// grows with release semantics after the last write to the rows it passes.
unsafe impl<T: Send + Sync> Sync for SharedRows<T> {}

impl<T: Copy + Default> SharedRows<T> {
    pub fn allocate(stride: usize, rows: usize) -> RowsWriter<T> {
        let values = Box::into_raw(vec![T::default(); stride * rows].into_boxed_slice());
        // SAFETY: `UnsafeCell<T>` has the layout of `T`, and the box was just given up.
        let cells = unsafe { Box::from_raw(values as *mut [UnsafeCell<T>]) };
        RowsWriter {
            rows: Arc::new(Self {
                cells,
                stride,
                ready: AtomicUsize::new(0),
                waiting: AtomicUsize::new(0),
                lock: Mutex::new(()),
                changed: Condvar::new(),
            }),
        }
    }
}

impl<T> SharedRows<T> {
    pub const fn stride(&self) -> usize {
        self.stride
    }

    pub fn count(&self) -> usize {
        self.cells.len().checked_div(self.stride).unwrap_or(0)
    }

    /// Waits until the rows are finished.
    #[inline]
    pub fn read(&self, rows: Range<usize>) -> &[T] {
        if rows.end > self.ready.load(Ordering::Acquire) {
            self.wait(rows.end);
        }
        let cells = &self.cells[rows.start * self.stride..rows.end * self.stride];
        // SAFETY: the rows are ready, so nobody writes to them as long as `self` lives, and `UnsafeCell<T>` has the
        // layout of `T`.
        unsafe { std::slice::from_raw_parts(cells.as_ptr().cast(), cells.len()) }
    }

    #[cold]
    fn wait(&self, end: usize) {
        assert!(end <= self.count(), "rows outside of the picture");
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let mut guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        while self.ready.load(Ordering::SeqCst) < end {
            guard = self.changed.wait(guard).unwrap_or_else(PoisonError::into_inner);
        }
        drop(guard);
        self.waiting.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The only one that writes to the rows. When it is gone, all rows are finished.
pub struct RowsWriter<T> {
    rows: Arc<SharedRows<T>>,
}

#[expect(
    clippy::needless_pass_by_ref_mut,
    reason = "exclusive borrows are what makes writing sound"
)]
impl<T> RowsWriter<T> {
    pub fn reader(&self) -> Arc<SharedRows<T>> {
        Arc::clone(&self.rows)
    }

    /// Takes back rows that nobody reads any more, to fill them again.
    pub fn reuse(rows: Arc<SharedRows<T>>) -> Option<Self> {
        let mut rows = rows;
        *Arc::get_mut(&mut rows)?.ready.get_mut() = 0;
        Some(Self { rows })
    }

    pub fn stride(&self) -> usize {
        self.rows.stride
    }

    pub fn count(&self) -> usize {
        self.rows.count()
    }

    pub fn write(&mut self, rows: Range<usize>) -> &mut [T] {
        let shared = &*self.rows;
        assert!(
            rows.start >= shared.ready.load(Ordering::Relaxed),
            "the rows are already finished"
        );
        let cells = &shared.cells[rows.start * shared.stride..rows.end * shared.stride];
        // SAFETY: readers never touch rows that are not ready, there is only one writer, which is borrowed mutably here,
        // and `UnsafeCell<T>` has the layout of `T`.
        unsafe { std::slice::from_raw_parts_mut(UnsafeCell::raw_get(cells.as_ptr()), cells.len()) }
    }

    /// All rows below this number are finished.
    pub fn finish(&mut self, end: usize) {
        let shared = &*self.rows;
        shared.ready.fetch_max(end.min(shared.count()), Ordering::SeqCst);
        if shared.waiting.load(Ordering::SeqCst) > 0 {
            drop(shared.lock.lock().unwrap_or_else(PoisonError::into_inner));
            shared.changed.notify_all();
        }
    }
}

impl<T> Drop for RowsWriter<T> {
    fn drop(&mut self) {
        self.finish(usize::MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readers_wait_for_rows() {
        let mut writer = SharedRows::<u32>::allocate(4, 8);
        let reader = writer.reader();
        std::thread::scope(|scope| {
            let sum = scope.spawn(move || {
                (0..8)
                    .map(|row| reader.read(row..row + 1).iter().sum::<u32>())
                    .sum::<u32>()
            });
            for row in 0..8 {
                writer.write(row..row + 1).fill(row as u32);
                if row % 2 == 1 && row < 7 {
                    writer.finish(row + 1);
                }
            }
            drop(writer);
            assert_eq!(sum.join().expect("no panic"), 4 * 28);
        });
    }

    #[test]
    fn rows_are_reused_when_nobody_reads() {
        let writer = SharedRows::<u8>::allocate(2, 2);
        let reader = writer.reader();
        drop(writer);
        let second = Arc::clone(&reader);
        assert!(RowsWriter::reuse(reader).is_none());
        let mut writer = RowsWriter::reuse(second).expect("the last one");
        writer.write(0..2).fill(1);
    }
}
