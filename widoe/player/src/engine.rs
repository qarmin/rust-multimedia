//! Plays a file on two threads: one decodes ahead into a short queue, the other shows every frame when it is due.

mod decoding;
mod showing;

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc},
    thread::JoinHandle,
    time::Duration,
};

use widoe::{Cancel, media::VideoCodec};
use zelazo::video::{FrameSource, VideoFrame};

#[derive(Debug, thiserror::Error)]
pub enum PlayError {
    /// Tells the path itself.
    #[error(transparent)]
    File(widoe::Error),
    #[error("cannot open {path:?}")]
    Open {
        path: PathBuf,
        #[source]
        source: widoe::Error,
    },
    #[error("cannot play {path:?}")]
    Decode {
        path: PathBuf,
        #[source]
        source: widoe::Error,
    },
    #[error("no picture of {path:?} could be decoded")]
    Empty { path: PathBuf },
    #[error("the decoder panicked on {path:?}, which is a bug of widoe")]
    Panicked { path: PathBuf },
    #[error("a picture cannot be shown")]
    Picture(#[from] zelazo::video::VideoError),
    #[error("cannot start a thread")]
    Thread(#[from] std::io::Error),
}

/// What is known once the first picture is decoded.
#[derive(Debug, Clone, PartialEq)]
pub struct Opened {
    pub codec: VideoCodec,
    /// Size of the upright picture with square pixels.
    pub size: (u32, u32),
    /// Seconds.
    pub duration: f64,
}

/// What the threads tell the window.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A frame is on the screen. Those from before the newest seek have an older number.
    Position {
        seek: u64,
        seconds: f64,
        /// Of the upright picture with square pixels.
        size: (u32, u32),
    },
    /// The last frame is on the screen.
    Ended {
        seek: u64,
    },
    Failed(String),
}

/// How the playback went, for judging the decoders.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub frames: u64,
    pub decoding: Duration,
    pub slowest: Duration,
    /// Frames that were ready only after their time.
    pub late: u64,
    pub damaged: u64,
    pub skipped_packets: u64,
}

struct Ready {
    /// Seconds since the first frame of the file.
    seconds: f64,
    frame: VideoFrame,
    size: (u32, u32),
    /// Shown at once, also while paused: the answer to a seek.
    at_once: bool,
}

#[derive(Default)]
struct State {
    queue: VecDeque<Ready>,
    /// Number of the newest seek.
    seek: u64,
    /// Where to go in seconds, until the decoder takes it.
    target: Option<f64>,
    /// Nothing comes after what is in the queue.
    at_end: bool,
    paused: bool,
    closing: bool,
    stats: Stats,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    source: FrameSource,
    tell: Box<dyn Fn(Event) + Send + Sync>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.changed.wait(state).unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_for<'a>(&self, state: MutexGuard<'a, State>, timeout: Duration) -> MutexGuard<'a, State> {
        let waited = self.changed.wait_timeout(state, timeout);
        waited.unwrap_or_else(PoisonError::into_inner).0
    }
}

/// A file being played; dropping it stops the threads.
pub struct Engine {
    shared: Arc<Shared>,
    cancel: Cancel,
    threads: Vec<JoinHandle<()>>,
}

impl Engine {
    /// Returns when the first picture is decoded and shown in `source`.
    pub fn open(
        path: PathBuf,
        source: FrameSource,
        tell: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<(Self, Opened), PlayError> {
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            changed: Condvar::new(),
            source,
            tell: Box::new(tell),
        });
        let cancel = Cancel::default();
        let (sender, opened) = mpsc::channel();
        let decoder = {
            let (shared, cancel, path) = (Arc::clone(&shared), cancel.clone(), path.clone());
            let thread = std::thread::Builder::new().name("decoder".to_owned());
            thread.spawn(move || decoding::run(&shared, &path, &cancel, &sender))?
        };
        let mut engine = Self {
            shared,
            cancel,
            threads: vec![decoder],
        };
        let opened = opened.recv().map_err(|_| PlayError::Panicked { path })??;
        let shared = Arc::clone(&engine.shared);
        let thread = std::thread::Builder::new().name("presenter".to_owned());
        engine.threads.push(thread.spawn(move || showing::run(&shared))?);
        Ok((engine, opened))
    }

    /// Goes to the frame shown at this time in seconds and returns the number of the seek. A newer seek replaces one that
    /// is not done yet.
    pub fn seek(&self, seconds: f64) -> u64 {
        let mut state = self.shared.lock();
        state.seek += 1;
        state.target = Some(seconds);
        state.queue.clear();
        state.at_end = false;
        self.shared.changed.notify_all();
        state.seek
    }

    pub fn set_paused(&self, paused: bool) {
        self.shared.lock().paused = paused;
        self.shared.changed.notify_all();
    }

    pub fn stats(&self) -> Stats {
        self.shared.lock().stats
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.shared.lock().closing = true;
        self.shared.changed.notify_all();
        for thread in self.threads.drain(..) {
            if thread.join().is_err() {
                log::error!("a thread of the player panicked");
            }
        }
    }
}

#[cfg(test)]
mod tests;
