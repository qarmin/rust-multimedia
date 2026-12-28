use std::{
    cell::Cell,
    num::NonZero,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::mpsc::Sender,
    thread::available_parallelism,
    time::{Duration, Instant},
};

use widoe::{
    Cancel, Limits, MappedFile, VideoReader,
    media::{Frame, Orientation, PixelAspect, VideoCodec},
};
use zelazo::video::VideoFrame;

use super::{Event, Opened, PlayError, Ready, Shared, State};
use crate::{describe, picture};

/// Frames decoded ahead, enough to hide that some take much longer than others.
const QUEUE_FRAMES: usize = 8;
/// Times are rounded to the time base of the container, a wanted one is not.
const TIME_TOLERANCE: f64 = 0.002;
/// A seek ahead by no more than this goes on decoding, instead of going back to a key frame.
const DECODE_AHEAD_SECONDS: f64 = 1.5;
/// During a long seek the picture shows this often how far it got, so that the player does not look stuck.
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

pub fn run(shared: &Shared, path: &Path, cancel: &Cancel, opened: &Sender<Result<Opened, PlayError>>) {
    let is_open = Cell::new(false);
    let play = || {
        let file = MappedFile::open(path).map_err(PlayError::File)?;
        let (mut decoding, info) = Decoding::open(shared, path, &file, cancel)?;
        is_open.set(true);
        if opened.send(Ok(info)).is_err() {
            return Ok(());
        }
        decoding.run()
    };
    let result =
        catch_unwind(AssertUnwindSafe(play)).unwrap_or_else(|_| Err(PlayError::Panicked { path: path.to_owned() }));
    let Err(error) = result else { return };
    if cancel.is_cancelled() {
        return;
    }
    if is_open.get() {
        (shared.tell)(Event::Failed(describe(&error)));
    } else if opened.send(Err(error)).is_err() {
        log::debug!("closed while opening");
    }
}

struct Decoding<'a> {
    shared: &'a Shared,
    path: &'a Path,
    reader: VideoReader<'a>,
    orientation: Orientation,
    /// Time of the first frame in the file, where the player counts from.
    origin: f64,
    /// Seconds of the frame decoded last.
    position: f64,
    /// Frames before this time are not shown, only decoded for others.
    target: Option<f64>,
    /// The last frame before the target, shown if the target lies past the end or when a newer seek comes.
    held: Option<Ready>,
    /// The way to the target did not begin at a key frame before it.
    went_on: bool,
    progress_shown: Instant,
    finished: bool,
}

impl<'a> Decoding<'a> {
    fn open(shared: &'a Shared, path: &'a Path, data: &'a [u8], cancel: &Cancel) -> Result<(Self, Opened), PlayError> {
        let failed = |source| PlayError::Open {
            path: path.to_owned(),
            source,
        };
        let mut reader = VideoReader::open(data, Limits::default(), cancel).map_err(failed)?;
        reader.set_threads(available_parallelism().map_or(1, NonZero::get));
        let duration = reader.duration().map_err(failed)?;
        let video = reader.track().video();
        let (codec, orientation) = video.map_or((VideoCodec::H264, Orientation::UPRIGHT), |video| {
            (video.codec, video.orientation)
        });
        let mut decoding = Self {
            shared,
            path,
            reader,
            orientation,
            origin: 0.0,
            position: 0.0,
            target: None,
            held: None,
            went_on: false,
            progress_shown: Instant::now(),
            finished: false,
        };
        let (time, frame, size) = decoding
            .next()?
            .ok_or_else(|| PlayError::Empty { path: path.to_owned() })?;
        decoding.origin = time;
        decoding.position = 0.0;
        let info = Opened { codec, size, duration };
        shared.lock().queue.push_back(Ready {
            seconds: 0.0,
            frame,
            size,
            at_once: true,
        });
        Ok((decoding, info))
    }

    /// Upright and with square pixels.
    fn size_of(&self, frame: &Frame) -> (u32, u32) {
        let video = self.reader.track().video();
        let aspect = video.map_or(PixelAspect::SQUARE, |video| video.pixel_aspect_of(frame));
        let (width, height) = aspect.shown_size((frame.width, frame.height));
        self.orientation.size_of((width, height))
    }

    /// The next frame, with its time in the file and its size on the screen.
    fn next(&mut self) -> Result<Option<(f64, VideoFrame, (u32, u32))>, PlayError> {
        let started = Instant::now();
        let next = self.reader.next_frame().map_err(|source| PlayError::Decode {
            path: self.path.to_owned(),
            source,
        })?;
        let took = started.elapsed();
        let mut state = self.shared.lock();
        let stats = &mut state.stats;
        stats.decoding += took;
        stats.slowest = stats.slowest.max(took);
        stats.skipped_packets = self.reader.skipped_packets();
        let Some((time, frame)) = next else {
            return Ok(None);
        };
        stats.frames += 1;
        stats.damaged += u64::from(frame.damaged);
        drop(state);
        let size = self.size_of(&frame);
        Ok(Some((time, picture::to_video_frame(&frame, self.orientation)?, size)))
    }

    fn run(&mut self) -> Result<(), PlayError> {
        loop {
            let mut state = self.shared.lock();
            while !state.closing && state.target.is_none() && (state.at_end || state.queue.len() >= QUEUE_FRAMES) {
                state = self.shared.wait(state);
            }
            if state.closing {
                return Ok(());
            }
            let target = state.target.take();
            if target.is_some() {
                self.preview(&state);
            }
            drop(state);
            if let Some(target) = target {
                self.go_to(target)?;
            }
            self.step()?;
        }
    }

    /// Shows how far the interrupted seek got, so that the picture follows a dragged seek bar.
    fn preview(&mut self, state: &State) {
        if let Some(held) = self.held.take()
            && !state.closing
        {
            self.shared.source.push(held.frame);
        }
    }

    fn go_to(&mut self, target: f64) -> Result<(), PlayError> {
        self.held = None;
        self.target = Some(target);
        self.progress_shown = Instant::now();
        let ahead = target - self.position;
        if ahead > TIME_TOLERANCE && ahead <= DECODE_AHEAD_SECONDS && !self.finished {
            self.went_on = true;
            return Ok(());
        }
        self.jump_to(target)
    }

    fn jump_to(&mut self, target: f64) -> Result<(), PlayError> {
        self.went_on = false;
        self.finished = false;
        let failed = |source| PlayError::Decode {
            path: self.path.to_owned(),
            source,
        };
        self.reader.seek_to_shown(self.origin + target).map_err(failed)
    }

    fn step(&mut self) -> Result<(), PlayError> {
        let next = self.next()?;
        let mut state = self.shared.lock();
        let Some((time, frame, size)) = next else {
            self.finished = true;
            if state.target.is_none() {
                if let (Some(target), None, true) = (self.target, &self.held, self.went_on) {
                    // the frames from here to the end were thrown away with the queue
                    drop(state);
                    return self.jump_to(target);
                }
                state.at_end = true;
                self.target = None;
                state.queue.extend(self.held.take());
                self.shared.changed.notify_all();
            }
            return Ok(());
        };
        let seconds = time - self.origin;
        self.position = seconds;
        let ready = Ready {
            seconds,
            frame,
            size,
            at_once: self.target.is_some(),
        };
        if self.target.is_some_and(|target| seconds + TIME_TOLERANCE < target) || state.target.is_some() {
            if self.progress_shown.elapsed() >= PROGRESS_EVERY {
                self.progress_shown = Instant::now();
                self.shared.source.push(ready.frame.clone());
            }
            self.held = Some(ready);
            return Ok(());
        }
        self.target = None;
        self.held = None;
        state.queue.push_back(ready);
        self.shared.changed.notify_all();
        Ok(())
    }
}
