//! Work on the parts of a picture on several threads.

use std::{
    panic::resume_unwind,
    sync::{Mutex, PoisonError},
    thread::{self, Builder},
};

use crate::decoders::common::interrupt;

/// Calls `work` for every item on up to `threads` threads, this one included, and returns the results in the order of
/// the items. A panic of `work` goes on in the caller.
pub fn map<T: Send, R: Send>(threads: usize, items: Vec<T>, work: impl Fn(T) -> R + Sync) -> Vec<R> {
    let threads = threads.min(items.len());
    if threads <= 1 {
        return items.into_iter().map(work).collect();
    }
    let queue = Mutex::new(items.into_iter().enumerate());
    let next = || queue.lock().unwrap_or_else(PoisonError::into_inner).next();
    let cancel = interrupt::current();
    let run = || {
        interrupt::watching(&cancel, || {
            let mut done = Vec::new();
            while let Some((index, item)) = next() {
                done.push((index, work(item)));
            }
            done
        })
    };
    let mut done = thread::scope(|scope| {
        // a thread that the system does not grant is only one helper less
        let helpers: Vec<_> = (1..threads)
            .map_while(|_| Builder::new().spawn_scoped(scope, run).ok())
            .collect();
        let mut done = run();
        for helper in helpers {
            done.extend(helper.join().unwrap_or_else(|panic| resume_unwind(panic)));
        }
        done
    });
    done.sort_unstable_by_key(|&(index, _)| index);
    done.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use std::panic::catch_unwind;

    use super::*;

    #[test]
    fn results_keep_the_order_of_the_items() {
        for threads in [0, 1, 3, 200] {
            let results = map(threads, (0..100).collect(), |item: u32| item * item);
            assert!(results.into_iter().eq((0..100).map(|item| item * item)), "{threads}");
        }
    }

    #[test]
    fn panics_reach_the_caller() {
        let failing = |item: u32| assert_ne!(item, 7, "expected by the test");
        for threads in [1, 4] {
            catch_unwind(|| map(threads, (0..100).collect(), failing)).unwrap_err();
        }
    }
}
