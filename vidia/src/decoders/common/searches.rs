//! What decoders have to share that search for wrong bits in the same packets one after the other, see [`wrong_bit`](super::wrong_bit).

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, Mutex, PoisonError},
};

/// Decisions that may be read for every byte of the packets without finding any wrong bit, some times as many as they have.
const DECISIONS_PER_BYTE: usize = 100;
/// Some seconds at least and at most.
const FEWEST_DECISIONS: usize = 1 << 25;
const MOST_DECISIONS: usize = 1 << 30;

/// How long wrong bits may still be searched for, and what the searches so far came to.
#[derive(Clone)]
pub struct Searches(Arc<Mutex<Memory>>);

struct Memory {
    decisions: usize,
    /// By a digest of the damaged data.
    results: HashMap<u64, Option<Vec<u8>>>,
}

impl Default for Searches {
    fn default() -> Self {
        Self::for_bytes(0)
    }
}

impl Searches {
    /// For packets with so many bytes.
    pub fn for_bytes(count: usize) -> Self {
        let decisions = count.saturating_mul(DECISIONS_PER_BYTE);
        Self(Arc::new(Mutex::new(Memory {
            decisions: decisions.clamp(FEWEST_DECISIONS, MOST_DECISIONS),
            results: HashMap::new(),
        })))
    }

    /// The data without its wrong bits, which `search` looks for unless the same data was searched before. It counts down how many decisions
    /// may be read.
    pub fn corrected(&self, data: &[u8], search: impl FnOnce(&mut usize) -> Option<Vec<u8>>) -> Option<Vec<u8>> {
        let mut hasher = DefaultHasher::new();
        data.hash(&mut hasher);
        let digest = hasher.finish();
        let mut memory = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = memory.results.get(&digest) {
            return known.clone();
        }
        let corrected = search(&mut memory.decisions);
        memory.results.insert(digest, corrected.clone());
        corrected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_data_is_searched_once() {
        let searches = Searches::default();
        let first = searches.corrected(&[1, 2], |decisions| {
            *decisions = 5;
            Some(vec![3])
        });
        assert_eq!(first, Some(vec![3]));
        assert_eq!(searches.corrected(&[1, 2], |_| unreachable!()), first);
        let other = searches.corrected(&[1], |decisions| {
            assert_eq!(*decisions, 5);
            None
        });
        assert_eq!(other, None);
    }
}
