//! Parts of the work that need nothing of each other, on several threads.

use std::{
    sync::{Mutex, PoisonError},
    thread,
};

/// What `work` makes of every part, in the order of the parts.
pub fn map<T: Send, R: Send>(parts: Vec<T>, threads: usize, work: impl Fn(T) -> R + Sync) -> Vec<R> {
    let helpers = threads.min(parts.len()).saturating_sub(1);
    if helpers == 0 {
        return parts.into_iter().map(work).collect();
    }
    let left = Mutex::new(parts.into_iter().enumerate());
    let run = || {
        let next = || left.lock().unwrap_or_else(PoisonError::into_inner).next();
        let done = std::iter::from_fn(next).map(|(index, part)| (index, work(part)));
        done.collect::<Vec<_>>()
    };
    let mut done = thread::scope(|scope| {
        let helpers: Vec<_> = (0..helpers).map(|_| scope.spawn(run)).collect();
        let mut done = run();
        for helper in helpers {
            done.extend(helper.join().expect("no panic in the other threads"));
        }
        done
    });
    done.sort_unstable_by_key(|&(index, _)| index);
    done.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::map;

    #[test]
    fn results_keep_the_order_of_the_parts() {
        for (count, threads) in [(0, 4), (1, 4), (100, 0), (100, 1), (100, 7)] {
            let doubled: Vec<usize> = (0..count).map(|value| 2 * value).collect();
            assert_eq!(map((0..count).collect(), threads, |value| 2 * value), doubled);
        }
    }
}
