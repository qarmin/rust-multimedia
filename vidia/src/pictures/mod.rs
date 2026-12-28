//! Many pictures of one video in one go: at given times, spread evenly or all key pictures.
//!
//! The video is opened once. Moments that are decoded from the same key picture share the way to them, pictures that
//! nothing needs are left out, and the groups are decoded side by side. Every picture is handed out as soon as it is
//! ready, upright, with square pixels and scaled down.
//!
//! ```no_run
//! use vidia::pictures::{Moments, PictureOptions, PictureSize, pictures};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let file = vidia::MappedFile::open("video.mp4")?;
//! let options = PictureOptions {
//!     size: PictureSize::Within { width: 320, height: 320 },
//!     threads: vidia::Threads::of_computer(),
//!     ..PictureOptions::default()
//! };
//! pictures(&file, &Moments::Spread(100), &options, |picture| match picture.image {
//!     Ok(image) => println!("{} at {:.2} s: {}x{}", picture.index, picture.time.as_secs_f64(), image.width(), image.height()),
//!     Err(error) => println!("{} is lost: {error}", picture.index),
//! })?;
//! # Ok(())
//! # }
//! ```

mod borders;
mod keys;
mod sheet;

use std::{
    ops::Range,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};

pub use borders::{BorderKind, BorderOptions, Crop, find_borders};
use imagia::Image;
pub use sheet::{SheetOptions, contact_sheet};

use crate::{
    containers::{self, Demuxer},
    control::{Control, Meter, Stage, Unit},
    error::{Error, Result},
    format::ContainerFormat,
    limits::Limits,
    media::{Frame, Orientation, PixelAspect, Track},
    rgb::RgbImage,
    seconds::as_duration,
    threads::{Borrowed, Threads},
    video_reader::VideoReader,
};

/// Memory all decoders of a file may take together, estimated from the frame size.
const DECODER_MEMORY: u64 = 2 << 30;
/// References, frames waiting for their turn and the picture being decoded, 1.5 to 3 bytes for each pixel.
const FRAMES_OF_A_DECODER: u64 = 24;
const BYTES_PER_PIXEL: u64 = 2;

/// Which pictures are wanted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Moments {
    /// Those shown at these times, in any order.
    At(Vec<Duration>),
    /// So many with the same distance between them and from both ends of the video.
    Spread(usize),
    /// All pictures that can be decoded without others, at least so far apart.
    KeyPictures { apart: Duration },
}

/// Which picture stands for a moment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Accuracy {
    /// The one that a player shows at that time.
    #[default]
    Exact,
    /// The key picture before it, many times faster as nothing else is decoded.
    KeyPicture,
}

/// How large pictures are handed out or encoded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PictureSize {
    /// That of the video.
    #[default]
    Same,
    /// As large as fits into this on the screen, but never larger than the video. `u32::MAX` leaves a side open.
    Within { width: u32, height: u32 },
}

impl PictureSize {
    /// Width and height of what the pictures have to fit into.
    pub(crate) const fn bounds(self) -> (u32, u32) {
        match self {
            Self::Same => (u32::MAX, u32::MAX),
            Self::Within { width, height } => (width, height),
        }
    }

    /// What pictures of a size are scaled to, with even sides, or `None` when they are small enough. `aspect` is the shape
    /// of their samples and `is_turned` tells that the video is shown on its side.
    pub fn scaled(self, size: (u32, u32), aspect: PixelAspect, is_turned: bool) -> Option<(u32, u32)> {
        let (most_wide, most_high) = self.bounds();
        let most = if is_turned {
            (most_high, most_wide)
        } else {
            (most_wide, most_high)
        };
        let shown = aspect.shown_size(size);
        let share = |most: u32, shown: u32| f64::from(most) / f64::from(shown.max(1));
        let factor = share(most.0, shown.0).min(share(most.1, shown.1));
        let side = |old: u32| ((f64::from(old) * factor / 2.0).round() as u32 * 2).min(old).max(2);
        (factor < 1.0).then(|| (side(size.0), side(size.1)))
    }
}

#[derive(Debug, Clone, Default)]
pub struct PictureOptions {
    pub size: PictureSize,
    pub accuracy: Accuracy,
    pub limits: Limits,
    pub control: Control,
    /// One unless said otherwise. The same `Threads` can serve several videos at once.
    pub threads: Threads,
}

#[derive(Debug, Clone)]
pub struct Picture {
    /// Place of the moment in [`Moments`].
    pub index: usize,
    /// Time that was asked for.
    pub wanted: Duration,
    /// Time from which on this picture is shown, `wanted` when there is none.
    pub time: Duration,
    pub image: Result<Image>,
}

/// Decodes the wanted pictures of the first video track and returns after the last one. `take` gets them as they become
/// ready, from several threads at a time and in any order. What is wrong with one of them is told in its place, an
/// error of the whole is that nothing can be decoded at all or that the work was stopped.
pub fn pictures(data: &[u8], moments: &Moments, options: &PictureOptions, take: impl Fn(Picture) + Sync) -> Result<()> {
    let images = Images { take, moments, options };
    look(data, moments, options, &images)
}

/// Sees the frames of all moments.
pub(crate) trait Viewer: Sync {
    /// What it keeps of a frame, which can be shown at several moments.
    type View;

    fn view(&self, track: &Track, frame: &Frame) -> Self::View;

    /// Takes what is shown at a moment. Returns whether it needs more of them.
    fn take(&self, index: usize, wanted: f64, shown: Option<&(f64, Self::View)>) -> bool;
}

struct Images<'o, T> {
    take: T,
    moments: &'o Moments,
    options: &'o PictureOptions,
}

impl<T: Fn(Picture) + Sync> Viewer for Images<'_, T> {
    type View = RgbImage;

    fn view(&self, track: &Track, frame: &Frame) -> RgbImage {
        let (orientation, aspect) = track
            .video()
            .map_or((Orientation::UPRIGHT, PixelAspect::SQUARE), |video| {
                (video.orientation, video.pixel_aspect_of(frame))
            });
        let (width, height) = self.options.size.bounds();
        frame.to_rgb_fitted_buffer(orientation, aspect, width, height)
    }

    fn take(&self, index: usize, wanted: f64, shown: Option<&(f64, RgbImage)>) -> bool {
        // the very time of the caller, not one that went through seconds
        let wanted = match self.moments {
            Moments::At(times) => times.get(index).copied(),
            _ => None,
        }
        .unwrap_or_else(|| as_duration(wanted));
        let (time, image) = shown.map_or_else(
            || {
                let nothing = Error::Malformed {
                    what: "video: no picture could be decoded for this moment",
                    offset: 0,
                };
                (wanted, Err(nothing))
            },
            |(time, image)| (as_duration(*time), Image::try_from(image.clone()).map_err(Error::from)),
        );
        (self.take)(Picture {
            index,
            wanted,
            time,
            image,
        });
        true
    }
}

fn look(data: &[u8], moments: &Moments, options: &PictureOptions, viewer: &impl Viewer) -> Result<()> {
    let mut reader = VideoReader::open(data, options.limits, options.control.flag())?;
    look_with(&mut reader, data, moments, options, viewer)
}

/// The same for a video that is open already. The reader has to seek afterwards.
pub(crate) fn look_with(
    reader: &mut VideoReader<'_>,
    data: &[u8],
    moments: &Moments,
    options: &PictureOptions,
    viewer: &impl Viewer,
) -> Result<()> {
    let work = Work {
        format: ContainerFormat::detect(data).ok_or(Error::UnknownFormat)?,
        track: reader.track().clone(),
        length: data.len() as u64,
        options,
        viewer,
        has_enough: AtomicBool::new(false),
        unsupported: Mutex::new(None),
        waiting: AtomicUsize::new(0),
        running: AtomicUsize::new(0),
    };
    match moments {
        Moments::At(times) => {
            /// A picture is found by the time that was told for it, which is rounded to nanoseconds.
            const ROUNDING: f64 = 1e-9;
            let times: Vec<_> = times.iter().map(|time| time.as_secs_f64() + ROUNDING).collect();
            work.at(reader, &times)
        }
        Moments::Spread(count) => {
            let times = spread(&reader.extent()?, *count);
            work.at(reader, &times)
        }
        Moments::KeyPictures { apart } => {
            let demuxer = containers::open(data, options.limits, options.control.flag())?;
            work.key_pictures(demuxer, apart.as_secs_f64())
        }
    }?;
    options.control.finish();
    Ok(())
}

/// All of them in the order of the moments.
pub fn collect(data: &[u8], moments: &Moments, options: &PictureOptions) -> Result<Vec<Picture>> {
    let collected = Mutex::new(Vec::new());
    pictures(data, moments, options, |picture| {
        collected.lock().unwrap_or_else(PoisonError::into_inner).push(picture);
    })?;
    let mut collected = collected.into_inner().unwrap_or_else(PoisonError::into_inner);
    collected.sort_by_key(|picture| picture.index);
    Ok(collected)
}

fn spread(extent: &Range<f64>, count: usize) -> Vec<f64> {
    let gap = (extent.end - extent.start) / (count as f64 + 1.0);
    (1..=count).map(|place| extent.start + place as f64 * gap).collect()
}

/// Moments decoded from the same key picture.
struct Group<'a> {
    /// Stands in front of the key picture.
    demuxer: Box<dyn Demuxer<'a> + Send + 'a>,
    /// Places and times in rising order.
    moments: Vec<(usize, f64)>,
}

struct Work<'o, V> {
    format: ContainerFormat,
    track: Track,
    /// Bytes of the file.
    length: u64,
    options: &'o PictureOptions,
    viewer: &'o V,
    /// The viewer needs no more.
    has_enough: AtomicBool,
    /// Found while decoding; the rest of the video would not be better.
    unsupported: Mutex<Option<Error>>,
    /// Groups that nobody decodes yet, and those that are being decoded.
    waiting: AtomicUsize,
    running: AtomicUsize,
}

impl<V: Viewer> Work<'_, V> {
    fn at(&self, reader: &mut VideoReader<'_>, times: &[f64]) -> Result<()> {
        let mut order: Vec<_> = times.iter().copied().enumerate().collect();
        order.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mut groups: Vec<Group<'_>> = Vec::new();
        let mut last = None;
        // most of the time goes into the pictures, but a container without an index is read up to the last one
        for (index, time) in order {
            let (key, demuxer) = reader.fork_at(time)?;
            if last.replace(key) != Some(key) {
                groups.push(Group {
                    demuxer,
                    moments: Vec::new(),
                });
            }
            if let Some(group) = groups.last_mut() {
                group.moments.push((index, time));
            }
        }
        let control = &self.options.control;
        let meter = control.stage(Stage::Decoding, Unit::Pictures, times.len() as u64, 1.0);
        self.waiting.store(groups.len(), Relaxed);
        self.options
            .threads
            .run_at_most(self.most_side_by_side(), groups, |group| {
                self.waiting.fetch_sub(1, Relaxed);
                self.running.fetch_add(1, Relaxed);
                if self.has_to_go_on() {
                    self.decode_group(group, &meter);
                }
                self.running.fetch_sub(1, Relaxed);
            });
        self.result()
    }

    fn most_side_by_side(&self) -> usize {
        let pixels = self
            .track
            .video()
            .map_or(0, |video| u64::from(video.width) * u64::from(video.height));
        let affordable = DECODER_MEMORY / (pixels * FRAMES_OF_A_DECODER * BYTES_PER_PIXEL).max(1);
        usize::try_from(affordable).unwrap_or(usize::MAX).max(1)
    }

    fn has_to_go_on(&self) -> bool {
        let unsupported = self.unsupported.lock().unwrap_or_else(PoisonError::into_inner);
        !self.options.control.is_cancelled() && !self.has_enough.load(Relaxed) && unsupported.is_none()
    }

    fn result(&self) -> Result<()> {
        self.options.control.check()?;
        let mut unsupported = self.unsupported.lock().unwrap_or_else(PoisonError::into_inner);
        unsupported.take().map_or(Ok(()), Err)
    }

    /// Notes an error that ends the whole work.
    fn fail(&self, error: Error) {
        let mut unsupported = self.unsupported.lock().unwrap_or_else(PoisonError::into_inner);
        unsupported.get_or_insert(error);
    }

    fn decode_group(&self, group: Group<'_>, meter: &Meter) {
        let mut waiting = group.moments.as_slice();
        let mut shown = None;
        if let Err(error) = self.decode_moments(group.demuxer, &mut waiting, &mut shown, meter) {
            self.fail(error);
            return;
        }
        for &(index, wanted) in waiting {
            self.hand_out(index, wanted, shown.as_ref());
            meter.add(1);
        }
    }

    /// Takes the moments off the front that were handed out. `shown` is the last picture so far.
    fn decode_moments<'a>(
        &self,
        demuxer: Box<dyn Demuxer<'a> + Send + 'a>,
        waiting: &mut &[(usize, f64)],
        shown: &mut Option<(f64, V::View)>,
        meter: &Meter,
    ) -> Result<()> {
        let options = self.options;
        let times: Vec<_> = waiting.iter().map(|&(_, time)| time).collect();
        let mut reader = VideoReader::with_demuxer(demuxer, self.format, options.limits, options.control.flag())?;
        let helpers = self.helpers();
        reader.set_threads(helpers.with_own());
        if options.accuracy == Accuracy::KeyPicture {
            let key = reader.next_key_frame(f64::NEG_INFINITY)?;
            *shown = key.map(|(time, frame)| (time, self.viewer.view(&self.track, &frame)));
            return Ok(());
        }
        reader.go_on_from_key(times);
        let mut last: Option<(f64, Frame)> = None;
        while !waiting.is_empty() && !self.has_enough.load(Relaxed) {
            let next = reader.next_frame()?;
            let next_time = next.as_ref().map_or(f64::INFINITY, |(time, _)| *time);
            let is_passed = |moment: Option<&(usize, f64)>| moment.is_some_and(|&(_, wanted)| wanted < next_time);
            if is_passed(waiting.first()) {
                // before the first picture that one has to do
                let frame = last.as_ref().or(next.as_ref());
                *shown = frame.map(|(time, frame)| (*time, self.viewer.view(&self.track, frame)));
                while let Some((&(index, wanted), rest)) = waiting.split_first()
                    && wanted < next_time
                {
                    self.hand_out(index, wanted, shown.as_ref());
                    meter.add(1);
                    *waiting = rest;
                }
            }
            if next.is_none() {
                break;
            }
            last = next;
        }
        Ok(())
    }

    /// Free threads work inside of the groups once there are no more groups for them.
    fn helpers(&self) -> Borrowed {
        let running = self.running.load(Relaxed);
        let room = self.most_side_by_side().saturating_sub(running);
        let threads = &self.options.threads;
        if self.waiting.load(Relaxed).min(room) > 0 {
            return threads.borrow(0);
        }
        threads.borrow(threads.free().div_ceil(running.max(1)))
    }

    fn hand_out(&self, index: usize, wanted: f64, shown: Option<&(f64, V::View)>) {
        if !self.viewer.take(index, wanted, shown) {
            self.has_enough.store(true, Relaxed);
        }
    }
}
