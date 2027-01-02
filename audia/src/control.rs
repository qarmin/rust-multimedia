use alloc::{sync::Arc, vec::Vec};
use core::{
    fmt,
    ops::{Deref, DerefMut},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
#[cfg(any(feature = "repair", feature = "tags"))]
use std::{
    fs::{self, File},
    io,
    path::PathBuf,
    sync::{
        atomic::AtomicU64,
        mpsc::{RecvTimeoutError, channel},
    },
    time::Instant,
};

use crate::error::{Error, Result};
#[cfg(feature = "std")]
use crate::threads;

/// Bounds on what a hostile file can make the library allocate or do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Limits {
    pub max_channels: u16,
    pub max_packet_bytes: usize,
    /// Silence put in place of missing sound, all of it together.
    pub max_silence: Duration,
    /// Samples of all channels together that [`crate::decode`] collects in memory.
    pub max_decoded_samples: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_channels: 256,
            max_packet_bytes: 1 << 26,
            max_silence: Duration::from_hours(1),
            max_decoded_samples: 1 << 30,
        }
    }
}

/// Tells every operation when to stop: it then returns an error of the kind [`crate::ErrorKind::Cancelled`] within 50 ms, whatever the size of the file. Clones refer to the same flag.
#[derive(Clone, Default)]
pub struct Cancel {
    flag: Arc<AtomicBool>,
    question: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl fmt::Debug for Cancel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Cancel").field(&self.flag).finish()
    }
}

/// Steps of a loop without reads between two looks at the flag. Each step takes less than a microsecond.
const STEPS: usize = 1 << 14;

impl Cancel {
    /// Shares a flag the application already has, such as the stop flag of a scan.
    pub const fn from_flag(flag: Arc<AtomicBool>) -> Self {
        Self { flag, question: None }
    }

    /// Asks the application, for example whether a deadline has passed. The question comes many thousand times a second, from the thread that works.
    pub fn from_fn(should_stop: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self {
            flag: Arc::default(),
            question: Some(Arc::new(should_stop)),
        }
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Relaxed) || self.question.as_ref().is_some_and(|question| question())
    }

    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            Err(Error::cancelled())
        } else {
            Ok(())
        }
    }

    /// Checks now and then in a loop of short steps.
    pub(crate) fn check_step(&self, step: usize) -> Result<()> {
        if step.is_multiple_of(STEPS) {
            self.check()
        } else {
            Ok(())
        }
    }

    /// Copies bytes in pieces, because hundreds of megabytes take a while even in memory.
    pub(crate) fn copy(&self, data: &[u8], out: &mut Vec<u8>) -> Result<()> {
        for piece in data.chunks(PIECE_BYTES) {
            self.check()?;
            out.extend_from_slice(piece);
        }
        Ok(())
    }

    #[cfg(any(
        feature = "tags",
        all(
            feature = "repair",
            any(
                feature = "ape",
                feature = "mp4",
                feature = "musepack",
                feature = "tta",
                feature = "wav"
            )
        )
    ))]
    pub(crate) fn copy_of(&self, data: &[u8]) -> Result<Vec<u8>> {
        let mut copy = Vec::with_capacity(data.len());
        self.copy(data, &mut copy)?;
        Ok(copy)
    }
}

/// Drops something large in a thread of its own, because giving back hundreds of megabytes of memory, or of a deleted file, takes a while.
pub(crate) fn drop_elsewhere(value: impl Send + 'static) {
    // Without a thread it is dropped here.
    #[cfg(feature = "std")]
    drop(threads::run(move || drop(value)));
    #[cfg(not(feature = "std"))]
    drop(value);
}

/// Bytes that are given back at once.
#[cfg(feature = "std")]
const FREED_BYTES: usize = 1 << 24;

/// The same for a list that may be long. In parts, because while the system takes back memory other threads that need some have to wait.
#[cfg(feature = "std")]
pub(crate) fn free_elsewhere<T: Send + 'static>(mut list: Vec<T>) {
    let part = FREED_BYTES / size_of::<T>().max(1);
    if list.capacity() <= part {
        return;
    }
    drop(threads::run(move || {
        while list.len() > part {
            list.truncate(list.len() - part);
            list.shrink_to_fit();
        }
    }));
}

#[cfg(not(feature = "std"))]
pub(crate) fn free_elsewhere<T>(list: Vec<T>) {
    drop(list);
}

/// A list that may get so long that giving it back takes a while, wherever an operation is stopped.
#[derive(Debug, Clone)]
pub(crate) struct LongList<T: Send + 'static>(Vec<T>);

impl<T: Send> Default for LongList<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T: Send> From<Vec<T>> for LongList<T> {
    fn from(list: Vec<T>) -> Self {
        Self(list)
    }
}

impl<T: Send> Deref for LongList<T> {
    type Target = Vec<T>;

    fn deref(&self) -> &Vec<T> {
        &self.0
    }
}

impl<T: Send> DerefMut for LongList<T> {
    fn deref_mut(&mut self) -> &mut Vec<T> {
        &mut self.0
    }
}

impl<T: Send> Drop for LongList<T> {
    fn drop(&mut self) {
        free_elsewhere(core::mem::take(&mut self.0));
    }
}

/// While another thread waits for the system.
#[cfg(any(feature = "repair", feature = "tags"))]
const WAIT: Duration = Duration::from_millis(5);

/// Does what the system may need long for in a thread of its own. `None` when it is stopped meanwhile; the work is finished nevertheless.
#[cfg(any(feature = "repair", feature = "tags"))]
pub(crate) fn wait_for<T: Send + 'static>(
    cancel: &Cancel,
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Option<io::Result<T>> {
    let (sender, receiver) = channel();
    if let Err(error) = threads::run(move || drop(sender.send(work()))) {
        return Some(Err(error));
    }
    loop {
        match receiver.recv_timeout(WAIT) {
            Ok(result) => return Some(result),
            Err(RecvTimeoutError::Disconnected) => {
                return Some(Err(io::Error::other("the thread that waits for the disk is gone")));
            }
            Err(RecvTimeoutError::Timeout) if cancel.is_cancelled() => return None,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// A stopped operation waits this long for a file to be removed.
#[cfg(any(feature = "repair", feature = "tags"))]
const REMOVE_WAIT: Duration = Duration::from_millis(15);

/// Removes a file that is not to be kept. When the disk is so busy that this takes longer than a stopped operation may, it is finished behind its back.
#[cfg(any(feature = "repair", feature = "tags"))]
pub(crate) fn remove(path: PathBuf, file: File, cancel: &Cancel) -> io::Result<()> {
    let work = move || {
        let removed = fs::remove_file(path);
        // As long as it is open only its name is gone, which is quick for a file of any length.
        drop_elsewhere(file);
        removed
    };
    let (cancel, start) = (cancel.clone(), Instant::now());
    let is_late = Cancel::from_fn(move || start.elapsed() > REMOVE_WAIT && cancel.is_cancelled());
    wait_for(&is_late, work).unwrap_or(Ok(()))
}

/// Bytes that are read, written or copied between two looks at the flag.
pub(crate) const PIECE_BYTES: usize = 1 << 18;

/// What an operation is doing. Only [`crate::repair`] and changes of tags have more than one or two stages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Stage {
    /// Walks through a file whose description is spread over all of it. Most files have no such stage.
    Opening,
    /// Reads, decodes, checks, hashes or compares.
    Reading,
    /// Looks for wrong bits that checksums can locate.
    Mending,
    /// Writes a new file, and before that finds out what goes into it.
    Writing,
    /// Checks the new file.
    Verifying,
}

/// How far an operation is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub stage: Stage,
    /// Bytes of `total`, which never become fewer within a stage, except when the application itself goes back in the file. The next stage may begin before all are done.
    pub done: u64,
    /// Size of the file that is worked on.
    pub total: u64,
}

/// Called with every step of an operation, many times a second.
#[derive(Clone)]
pub struct Progress(Arc<dyn Fn(Step) + Send + Sync>);

impl Progress {
    pub fn new(report: impl Fn(Step) + Send + Sync + 'static) -> Self {
        Self(Arc::new(report))
    }

    pub fn report(&self, step: Step) {
        (self.0)(step);
    }
}

impl fmt::Debug for Progress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Progress")
    }
}

/// How an application steers an operation; every operation takes one.
#[derive(Debug, Clone, Default)]
pub struct Control {
    pub limits: Limits,
    pub cancel: Cancel,
    pub progress: Option<Progress>,
}

impl Control {
    pub(crate) fn report(&self, done: u64, total: u64) {
        self.report_in(Stage::Reading, done, total);
    }

    pub(crate) fn report_in(&self, stage: Stage, done: u64, total: u64) {
        if let Some(progress) = &self.progress {
            progress.report(Step {
                stage,
                done: done.min(total),
                total,
            });
        }
    }

    /// For one of several passes over a file that make up a stage together. What it reports in whatever stage of its own becomes the part `index` of `count`.
    #[cfg(any(feature = "repair", feature = "tags"))]
    pub(crate) fn part(&self, stage: Stage, index: u64, count: u64) -> Self {
        let Some(outer) = self.progress.clone() else {
            return self.clone();
        };
        let furthest = AtomicU64::new(0);
        let report = move |Step {
                               stage: inner,
                               done,
                               total,
                           }: Step| {
            let sum = u128::from(index) * u128::from(total) + u128::from(done);
            let done = sum.checked_div(u128::from(count)).unwrap_or(0) as u64;
            // A pass opens the file again and may look at parts of it several times.
            if inner != Stage::Opening && done > furthest.fetch_max(done, Ordering::Relaxed) {
                outer.report(Step { stage, done, total });
            }
        };
        Self {
            progress: Some(Progress::new(report)),
            ..self.clone()
        }
    }
}

#[cfg(all(test, feature = "repair"))]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[test]
    fn parts_of_a_stage_follow_each_other() {
        let steps = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&steps);
        let control = Control {
            progress: Some(Progress::new(move |step| seen.lock().unwrap().push(step))),
            ..Control::default()
        };
        for index in 0..2 {
            let part = control.part(Stage::Mending, index, 2);
            part.report_in(Stage::Opening, 100, 100);
            for done in [40, 20, 100] {
                part.report(done, 100);
            }
        }
        let steps = steps.lock().unwrap();
        assert!(
            steps
                .iter()
                .all(|step| step.stage == Stage::Mending && step.total == 100)
        );
        assert_eq!(
            steps.iter().map(|step| step.done).collect::<Vec<_>>(),
            [20, 50, 70, 100]
        );
    }

    #[test]
    fn a_question_stops_like_a_flag() {
        let cancel = Cancel::from_fn(|| true);
        cancel.check().unwrap_err();
        Cancel::from_fn(|| false).check().unwrap();
    }
}
