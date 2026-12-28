//! How a program watches and stops long operations.
//!
//! Every long operation takes a [`Control`]. The program keeps a clone of it, asks it for the [`Progress`] whenever it
//! draws its window, or gets called when something changed, and stops the work with [`Control::cancel`], which takes
//! effect within a fraction of a second.
//!
//! ```
//! use widoe::Control;
//!
//! let control = Control::default();
//! let shown = control.clone();
//! // another thread works with `control`, for example in `CheckOptions::control`
//! let progress = shown.progress();
//! assert!(progress.fraction <= 1.0);
//! shown.cancel();
//! assert!(control.check().is_err());
//! ```

use std::{
    fmt,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};

use crate::{error::Result, limits::Cancel};

/// The whole of a piece of work in the fixed point numbers that are added up.
const WHOLE: u64 = 1 << 40;
/// A listener hears of every such part of the whole, so that it costs nothing to report every packet.
const HEARD_STEPS: u64 = 1000;

/// What is going on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Stage {
    /// Nothing has begun yet.
    #[default]
    Waiting,
    /// The packets of a file are read.
    Reading,
    /// Pictures are decoded.
    Decoding,
    /// A damaged file is searched for something that is still of use.
    Searching,
    /// Files are compared with each other.
    Comparing,
    Encoding,
    Writing,
    /// A new file is read back.
    Verifying,
    /// Several files are worked on, each of them in a stage of its own.
    Files,
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Waiting => "waiting",
            Self::Reading => "reading",
            Self::Decoding => "decoding",
            Self::Searching => "searching",
            Self::Comparing => "comparing",
            Self::Encoding => "encoding",
            Self::Writing => "writing",
            Self::Verifying => "verifying",
            Self::Files => "files",
        })
    }
}

/// What [`Progress::done`] counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Unit {
    #[default]
    Bytes,
    Packets,
    Pictures,
    Files,
}

impl fmt::Display for Unit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Bytes => "bytes",
            Self::Packets => "packets",
            Self::Pictures => "pictures",
            Self::Files => "files",
        })
    }
}

/// How far an operation is at one moment.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Progress {
    /// Share of the whole operation, from 0 to 1. It never falls.
    pub fraction: f64,
    pub stage: Stage,
    /// Of this stage; starts again from zero with the next one.
    pub done: u64,
    /// Of this stage, zero when nobody can tell.
    pub total: u64,
    pub unit: Unit,
}

type Callback = dyn Fn(Progress) + Send + Sync;

struct Listener {
    /// The last step that was told.
    told: Mutex<Option<u64>>,
    call: Box<Callback>,
}

/// What a stage counts, shared by all threads that work on it.
#[derive(Default)]
struct Counter {
    stage: Stage,
    unit: Unit,
    total: u64,
    done: AtomicU64,
    /// The part of [`WHOLE`] that was passed on already.
    passed: AtomicU64,
}

/// A piece of work, whose pieces add up to [`WHOLE`].
#[derive(Default)]
struct Node {
    parent: Option<(Arc<Self>, f64)>,
    raised: AtomicU64,
    /// The stage to show, which pieces done one after another share with the whole.
    shown: Arc<Mutex<Arc<Counter>>>,
    listener: Option<Listener>,
    cancel: Cancel,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn share_of(amount: u64, share: f64) -> u64 {
    (amount as f64 * share.clamp(0.0, 1.0)) as u64
}

impl Node {
    fn raise(&self, amount: u64) {
        if amount == 0 {
            return;
        }
        let before = self.raised.fetch_add(amount, Relaxed);
        if let Some((parent, share)) = &self.parent {
            // from the sums, so that nothing is lost by rounding many small amounts
            let after = before + amount;
            parent.raise(share_of(after.min(WHOLE), *share).saturating_sub(share_of(before.min(WHOLE), *share)));
        }
        self.tell(false);
    }

    fn complete(&self) {
        self.raise(WHOLE.saturating_sub(self.raised.load(Relaxed)));
    }

    fn progress(&self) -> Progress {
        let counter = Arc::clone(&lock(&self.shown));
        Progress {
            fraction: self.raised.load(Relaxed).min(WHOLE) as f64 / WHOLE as f64,
            stage: counter.stage,
            done: counter.done.load(Relaxed).min(match counter.total {
                0 => u64::MAX,
                total => total,
            }),
            total: counter.total,
            unit: counter.unit,
        }
    }

    fn tell(&self, is_new_stage: bool) {
        if let Some(listener) = &self.listener {
            let step = || Some(self.raised.load(Relaxed).min(WHOLE) / (WHOLE / HEARD_STEPS));
            // threads that find another one telling have nothing newer to say, but for a stage or the end
            let is_last = step() >= Some(HEARD_STEPS);
            let told = if is_new_stage || is_last {
                Some(lock(&listener.told))
            } else {
                listener.told.try_lock().ok()
            };
            if let Some(mut told) = told
                && (is_new_stage || step() > *told)
            {
                *told = step();
                (listener.call)(self.progress());
            }
        }
        if is_new_stage
            && let Some((parent, _)) = &self.parent
            && Arc::ptr_eq(&parent.shown, &self.shown)
        {
            parent.tell(true);
        }
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        if !self.cancel.is_cancelled() {
            self.complete();
        }
    }
}

/// The wish to stop a long operation and what is known about its progress. Clones belong to the same operation.
///
/// One of them serves one operation. For several files make one for each with [`item`](Self::item).
#[derive(Clone, Default)]
pub struct Control(Arc<Node>);

impl fmt::Debug for Control {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let progress = self.progress();
        let mut debug = f.debug_struct("Control");
        debug.field("progress", &progress);
        debug.field("cancelled", &self.is_cancelled()).finish()
    }
}

impl From<Cancel> for Control {
    fn from(cancel: Cancel) -> Self {
        let mut node = Node::default();
        node.cancel = cancel;
        Self(Arc::new(node))
    }
}

impl Control {
    /// Calls back at the start of every stage and for every thousandth part of the work, from the threads that do the
    /// work, one at a time. The callback should return at once and must not wait for the operation.
    pub fn with_listener(cancel: Cancel, listener: impl Fn(Progress) + Send + Sync + 'static) -> Self {
        let mut node = Node::default();
        node.cancel = cancel;
        node.listener = Some(Listener {
            told: Mutex::new(None),
            call: Box::new(listener),
        });
        Self(Arc::new(node))
    }

    /// Asks the operation to stop; it returns [`Error::Cancelled`](crate::Error::Cancelled) soon.
    pub fn cancel(&self) {
        self.0.cancel.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancel.is_cancelled()
    }

    /// An error once the operation has to stop.
    pub fn check(&self) -> Result<()> {
        self.0.cancel.check()
    }

    /// The flag alone, for what has no progress of its own.
    pub fn flag(&self) -> &Cancel {
        &self.0.cancel
    }

    pub fn progress(&self) -> Progress {
        self.0.progress()
    }

    /// A piece of the work that takes this share of it, from 0 to 1, for pieces done one after another. What happens in
    /// it is shown as what happens in the whole. Its share is complete at the latest when its last clone is gone.
    pub fn part(&self, share: f64) -> Self {
        self.child(share, Arc::clone(&self.0.shown))
    }

    /// Like [`part`](Self::part) for work done side by side, such as one of many files, which has a stage of its own.
    pub fn item(&self, share: f64) -> Self {
        self.child(share, Arc::default())
    }

    fn child(&self, share: f64, shown: Arc<Mutex<Arc<Counter>>>) -> Self {
        let mut node = Node::default();
        node.parent = Some((Arc::clone(&self.0), share));
        node.shown = shown;
        node.cancel = self.0.cancel.clone();
        Self(Arc::new(node))
    }

    /// Begins a stage that takes this share of the work, from 0 to 1. A `total` of zero means that it is not known.
    pub fn stage(&self, stage: Stage, unit: Unit, total: u64, share: f64) -> Meter {
        let counter = Arc::new(Counter {
            stage,
            unit,
            total,
            ..Counter::default()
        });
        *lock(&self.0.shown) = Arc::clone(&counter);
        self.0.tell(true);
        Meter {
            counter,
            node: Arc::clone(&self.0),
            share,
        }
    }

    /// Everything is done, also what turned out not to be needed.
    pub fn finish(&self) {
        self.0.complete();
    }
}

/// Counts what is done in a stage, from any number of threads. The share of the stage is complete when it is dropped.
pub struct Meter {
    counter: Arc<Counter>,
    node: Arc<Node>,
    share: f64,
}

impl Meter {
    pub fn add(&self, amount: u64) {
        let before = self.counter.done.fetch_add(amount, Relaxed);
        self.pass_on(before.saturating_add(amount));
    }

    /// Everything up to here is done. A smaller number than before changes nothing.
    pub fn reach(&self, done: u64) {
        if self.counter.done.fetch_max(done, Relaxed) < done {
            self.pass_on(done);
        }
    }

    /// An error once the operation has to stop.
    pub fn check(&self) -> Result<()> {
        self.node.cancel.check()
    }

    fn pass_on(&self, done: u64) {
        if self.counter.total > 0 {
            self.pass(share_of(WHOLE, done as f64 / self.counter.total as f64));
        }
    }

    fn pass(&self, fraction: u64) {
        let before = self.counter.passed.fetch_max(fraction, Relaxed);
        if fraction > before {
            let (after, before) = (share_of(fraction, self.share), share_of(before, self.share));
            self.node.raise(after - before);
        }
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        if !self.node.cancel.is_cancelled() {
            self.pass(WHOLE);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::atomic::AtomicUsize, thread};

    use super::*;

    const TOLERANCE: f64 = 1e-6;

    #[test]
    fn shares_add_up() {
        let control = Control::default();
        let reading = control.stage(Stage::Reading, Unit::Bytes, 200, 0.25);
        reading.reach(100);
        reading.reach(50);
        let progress = control.progress();
        assert_eq!(
            (progress.stage, progress.done, progress.total),
            (Stage::Reading, 100, 200)
        );
        assert!((progress.fraction - 0.125).abs() < TOLERANCE);
        drop(reading);
        let part = control.part(0.75);
        let decoding = part.stage(Stage::Decoding, Unit::Pictures, 3, 1.0);
        decoding.add(1);
        assert_eq!(control.progress().stage, Stage::Decoding);
        assert!((control.progress().fraction - 0.5).abs() < TOLERANCE);
        drop((decoding, part));
        assert!((control.progress().fraction - 1.0).abs() < TOLERANCE);
    }

    #[test]
    fn files_side_by_side_never_go_backwards() {
        const FILES: usize = 7;
        const PACKETS: u64 = 5000;
        let heard = Arc::new(Mutex::new(Vec::new()));
        let calls = Arc::clone(&heard);
        let control = Control::with_listener(Cancel::default(), move |progress| lock(&calls).push(progress));
        let files = control.stage(Stage::Files, Unit::Files, FILES as u64, 0.0);
        let next = AtomicUsize::new(0);
        thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    while next.fetch_add(1, Relaxed) < FILES {
                        let item = control.item(1.0 / FILES as f64);
                        let meter = item.stage(Stage::Decoding, Unit::Packets, PACKETS, 1.0);
                        (0..PACKETS).for_each(|_| meter.add(1));
                        files.add(1);
                    }
                });
            }
        });
        let heard = lock(&heard);
        assert!(heard.is_sorted_by(|a, b| a.fraction <= b.fraction));
        let last = heard.last().unwrap();
        assert_eq!((last.stage, last.total), (Stage::Files, FILES as u64));
        assert!((control.progress().fraction - 1.0).abs() < TOLERANCE);
        assert!(
            heard.len() > 100 && heard.len() <= HEARD_STEPS as usize + 2,
            "{}",
            heard.len()
        );
    }

    #[test]
    fn a_cancelled_operation_does_not_look_finished() {
        let control = Control::default();
        let part = control.part(0.5);
        let meter = part.stage(Stage::Writing, Unit::Bytes, 10, 1.0);
        meter.add(2);
        control.cancel();
        assert!(meter.check().is_err());
        drop((meter, part));
        assert!((control.progress().fraction - 0.1).abs() < TOLERANCE);
    }
}
