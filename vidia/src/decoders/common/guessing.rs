//! Trying out parameter sets for streams that lost theirs.

use std::{
    num::NonZeroUsize,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

use super::{error::Result, limits::Cancel};

/// Sizes that need cropping or are so common that they are tried first; portrait ones follow from them.
pub const COMMON_SIZES: [(u32, u32); 52] = [
    (1920, 1080),
    (1280, 720),
    (3840, 2160),
    (854, 480),
    (852, 480),
    (640, 360),
    (640, 480),
    (720, 576),
    (720, 480),
    (1920, 800),
    (1920, 804),
    (1280, 534),
    (2560, 1440),
    (1440, 1080),
    (1024, 576),
    (960, 540),
    (480, 360),
    (480, 270),
    (426, 240),
    (320, 240),
    (320, 180),
    (4096, 2160),
    (2704, 1520),
    (1366, 768),
    (1920, 1440),
    (2304, 1296),
    (2688, 1512),
    (2720, 1530),
    (2880, 1620),
    (3200, 1800),
    (3840, 1600),
    (2560, 1080),
    (3440, 1440),
    (2592, 1944),
    (2704, 2028),
    (4000, 3000),
    (5120, 2880),
    (5312, 2988),
    (7680, 4320),
    (1280, 960),
    (1600, 1200),
    (1600, 720),
    (2400, 1080),
    (960, 720),
    (800, 600),
    (800, 480),
    (704, 576),
    (720, 720),
    (1080, 1080),
    (352, 288),
    (176, 144),
    (640, 352),
];

/// Pictures that seem to be somewhere in data, found by nothing but the headers of their slices.
#[derive(Debug, Clone, Copy, Default)]
pub struct Counted {
    pub pictures: usize,
    bytes: usize,
    /// Bytes from the first one to the end of the last one.
    span: usize,
}

impl Counted {
    /// Of pictures with these slices, which are parts of the data.
    pub fn new<'a>(data: &[u8], pictures: impl Iterator<Item = &'a [&'a [u8]]> + Clone) -> Self {
        let place = |slice: &[u8]| slice.as_ptr() as usize - data.as_ptr() as usize;
        let slices = pictures.clone().flatten();
        let start = slices.clone().map(|slice| place(slice)).next().unwrap_or(0);
        let end = slices.clone().map(|slice| place(slice) + slice.len()).last();
        Self {
            pictures: pictures.count(),
            bytes: slices.map(|slice| slice.len()).sum(),
            span: end.unwrap_or(start) - start,
        }
    }

    /// Chance finds a few large pictures in other data, but not many that make up most of it.
    pub const fn is_stream(&self) -> bool {
        const MANY: usize = 32;
        self.pictures >= MANY && self.bytes > self.span / 2
    }
}

/// Runs the attempts on several threads and returns the first one in their order that passes.
pub fn first_passing<T: Copy + Sync>(
    attempts: &[T],
    threads: usize,
    cancel: &Cancel,
    passes: impl Fn(&T) -> bool + Sync,
) -> Result<Option<T>> {
    let next = AtomicUsize::new(0);
    let best = AtomicUsize::new(usize::MAX);
    let work = || {
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(attempt) = attempts.get(index) else { break };
            if index > best.load(Ordering::Relaxed) || cancel.is_cancelled() {
                break;
            }
            if passes(attempt) {
                best.fetch_min(index, Ordering::Relaxed);
            }
        }
    };
    let available = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    thread::scope(|scope| {
        for _ in 1..threads.min(available) {
            scope.spawn(work);
        }
        work();
    });
    cancel.check()?;
    Ok(attempts.get(best.into_inner()).copied())
}

/// All attempts that pass, in their order.
pub fn passing<T: Copy + Send + Sync>(
    attempts: &[T],
    threads: usize,
    cancel: &Cancel,
    passes: impl Fn(&T) -> bool + Sync,
) -> Result<Vec<T>> {
    let found = kept(attempts, threads, cancel, |attempt| passes(attempt).then_some(()))?;
    Ok(found.into_iter().map(|(attempt, ())| attempt).collect())
}

/// All attempts that give a result, in their order.
pub fn kept<T: Copy + Send + Sync, R: Send>(
    attempts: &[T],
    threads: usize,
    cancel: &Cancel,
    result: impl Fn(&T) -> Option<R> + Sync,
) -> Result<Vec<(T, R)>> {
    let next = AtomicUsize::new(0);
    let work = || {
        let mut found = Vec::new();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(attempt) = attempts.get(index).filter(|_| !cancel.is_cancelled()) else {
                return found;
            };
            if let Some(result) = result(attempt) {
                found.push((index, *attempt, result));
            }
        }
    };
    let available = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let mut found = thread::scope(|scope| {
        let workers: Vec<_> = (1..threads.min(available)).map(|_| scope.spawn(work)).collect();
        let mut found = work();
        for worker in workers {
            found.extend(worker.join().unwrap_or_default());
        }
        found
    });
    cancel.check()?;
    found.sort_unstable_by_key(|&(index, ..)| index);
    Ok(found
        .into_iter()
        .map(|(_, attempt, result)| (attempt, result))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_few_large_pictures_are_no_stream() {
        const SIDE: usize = 100;
        let data = vec![0; 100 * SIDE];
        let is_stream = |count: usize, bytes: usize| {
            let slices: Vec<_> = data.chunks(SIDE).take(count).map(|chunk| [&chunk[..bytes]]).collect();
            let counted = Counted::new(&data, slices.iter().map(<[_; 1]>::as_slice));
            assert_eq!(counted.pictures, count);
            counted.is_stream()
        };
        assert!(is_stream(100, 90));
        assert!(!is_stream(10, 100));
        // mostly something else lies between them
        assert!(!is_stream(100, 10));
        assert!(!is_stream(0, 0));
    }
}
