//! Stopping a decoder in the middle of a picture.
//!
//! The library calls a decoder inside of [`watching`]. A decoder asks [`requested`] once for every row or two of
//! blocks and breaks off when it is true, with any result: the library then drops the decoder and reports
//! [`Error::Cancelled`](crate::decoders::common::Error::Cancelled). The threads of [`parallel::map`](crate::decoders::common::parallel::map) know the flag as
//! well; a decoder with threads of its own takes [`current`] along to them, and must not wait long for them in `drop`.

use std::cell::RefCell;

use crate::decoders::common::limits::Cancel;

/// What decoders say about a picture that they did not finish; the library never shows it.
pub const STOPPED: &str = "stopped in the middle of a picture";

thread_local! {
    static CURRENT: RefCell<Cancel> = RefCell::default();
}

/// Puts the flag from before back, also after a panic.
struct Restore(Cancel);

impl Drop for Restore {
    fn drop(&mut self) {
        CURRENT.set(std::mem::take(&mut self.0));
    }
}

/// Does the work with this flag as the one that [`requested`] asks on this thread.
pub fn watching<R>(cancel: &Cancel, work: impl FnOnce() -> R) -> R {
    let _restore = Restore(CURRENT.replace(cancel.clone()));
    work()
}

pub fn current() -> Cancel {
    CURRENT.with_borrow(Clone::clone)
}

/// Whether the work on this thread is of no use any more.
pub fn requested() -> bool {
    CURRENT.with_borrow(Cancel::is_cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::common::parallel;

    #[test]
    fn the_flag_is_known_inside_only() {
        let (outer, inner) = (Cancel::default(), Cancel::default());
        inner.cancel();
        watching(&outer, || {
            assert!(!requested());
            assert!(watching(&inner, requested));
            let everywhere = watching(&inner, || parallel::map(3, vec![(); 50], |()| requested()));
            assert!(everywhere.into_iter().all(|known| known));
            assert!(!requested());
        });
        assert!(!requested());
    }
}
