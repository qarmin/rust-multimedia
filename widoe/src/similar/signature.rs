use std::{
    array,
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use super::{
    hash::{PictureBits, WINDOW_PICTURES, WindowBits},
    picture::{Bars, EMPTY_PICTURE, SmallPicture},
};
use crate::{
    control::Control,
    error::{Error, Result},
    limits::Limits,
    media::{Frame, Orientation, Track},
    pictures::{Moments, PictureOptions, Viewer, look_with},
    seconds::as_duration,
    threads::Threads,
    video_reader::VideoReader,
};

/// The first part of a video, often a logo shared by unrelated files, is skipped up to this share of the length.
const MAX_SKIPPED_SHARE: f64 = 0.15;
/// Distance in seconds between the scenes kept for finding clips.
const SCENE_SECONDS: f64 = 1.0;
const MAX_SCENES: usize = 4096;
/// Added to the end of a video, whose stated length may be a little too long.
const END_MARGIN: f64 = 0.1;
/// How much of the time goes into the windows when clips are looked for as well.
const WINDOWS_SHARE: f64 = 0.4;

#[derive(Debug, Clone)]
pub struct SignatureOptions {
    /// Left out at the start, at most 15% of the video.
    pub skip: Duration,
    /// Time windows spread evenly over the video. Only signatures made with the same windows can be compared.
    pub windows: usize,
    pub window_length: Duration,
    /// Leaves out black bars that all sampled pictures share, so that copies with and without them are the same. Without
    /// it the pictures are compared as they are, bars included.
    pub ignore_bars: bool,
    /// Also record what [`CompareOptions::clips`](super::CompareOptions::clips) needs to find a clip inside a longer video:
    /// every key picture, or one picture each second of a video up to [`dense_below`](Self::dense_below). Takes several
    /// times longer. Signatures with and without it can be compared, but not for clips.
    pub clips: bool,
    /// Videos up to this length are decoded whole with [`clips`](Self::clips).
    pub dense_below: Duration,
    pub limits: Limits,
    pub control: Control,
    /// One unless said otherwise. The same `Threads` can serve several videos at once.
    pub threads: Threads,
}

impl Default for SignatureOptions {
    fn default() -> Self {
        Self {
            skip: Duration::from_secs(15),
            windows: 5,
            window_length: Duration::from_secs(6),
            ignore_bars: true,
            clips: false,
            dense_below: Duration::from_secs(300),
            limits: Limits::default(),
            control: Control::default(),
            threads: Threads::default(),
        }
    }
}

impl SignatureOptions {
    /// Fewer and shorter windows, for less than half of the work. Copies that were encoded again are still found, whatever
    /// key pictures they have, but hardly any whose start was cut by a second, of which the default finds about half.
    pub fn quick() -> Self {
        Self {
            windows: 3,
            window_length: Duration::from_millis(1500),
            ..Self::default()
        }
    }
}

/// One picture and its time, for finding clips.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub(super) struct Scene {
    pub(super) seconds: f32,
    pub(super) bits: PictureBits,
}

/// What a video looks like, small enough to keep for every file of a collection.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Signature {
    pub duration: Duration,
    pub width: u32,
    pub height: u32,
    pub(super) windows: Vec<WindowBits>,
    /// `None` when they were not asked for.
    pub(super) scenes: Option<Vec<Scene>>,
}

impl Signature {
    /// Decodes the sampled parts of the first video track. Damaged places are skipped.
    pub fn new(data: &[u8], options: &SignatureOptions) -> Result<Self> {
        let mut reader = VideoReader::open(data, options.limits, options.control.flag())?;
        let extent = reader.extent()?;
        let duration = extent.end - extent.start;
        let is_dense = options.clips && duration <= options.dense_below.as_secs_f64();
        let mut times = window_times(duration, options);
        let in_windows = times.len();
        if is_dense {
            times.extend(scene_times(duration));
        }
        let in_file = |time: f64| as_duration(extent.start + time);
        let moments = Moments::At(times.into_iter().map(in_file).collect());
        let has_more = options.clips && !is_dense;
        let share = if has_more { WINDOWS_SHARE } else { 1.0 };
        let mut samples = sample(&mut reader, data, &moments, options, share)?;
        let (width, height) = samples
            .last_key_value()
            .map(|(_, (_, sample))| sample.size)
            .ok_or(Error::Malformed {
                what: "video: no frame could be decoded",
                offset: 0,
            })?;
        let mut of_scenes = samples.split_off(&in_windows);
        let windows = hash_windows(&samples, options);
        drop(samples);
        if has_more {
            let apart = as_duration(SCENE_SECONDS.max(duration / MAX_SCENES as f64));
            let moments = Moments::KeyPictures { apart };
            of_scenes = sample(&mut reader, data, &moments, options, 1.0 - WINDOWS_SHARE)?;
        }
        let signature = Self {
            duration: as_duration(duration),
            width,
            height,
            windows,
            scenes: options.clips.then(|| scenes(&of_scenes, extent.start, options)),
        };
        options.control.finish();
        Ok(signature)
    }

    /// Whether it was made with [`SignatureOptions::clips`].
    pub const fn has_scenes(&self) -> bool {
        self.scenes.is_some()
    }

    #[cfg(feature = "mmap")]
    pub fn from_path(path: impl AsRef<std::path::Path>, options: &SignatureOptions) -> Result<Self> {
        Self::new(&crate::MappedFile::open(path.as_ref())?, options)
    }
}

/// Times in seconds of all samples, window after window.
fn window_times(duration: f64, options: &SignatureOptions) -> Vec<f64> {
    let start = options.skip.as_secs_f64().min(duration * MAX_SKIPPED_SHARE).max(0.0);
    let usable = (duration - END_MARGIN - start).max(0.0);
    let length = options.window_length.as_secs_f64().clamp(0.0, usable);
    let gaps = options.windows.saturating_sub(1).max(1);
    let step = (usable - length) / gaps as f64;
    let sample = length / WINDOW_PICTURES as f64;
    let windows = (0..options.windows).map(|window| (window as f64).mul_add(step, start));
    windows
        .flat_map(|start| (0..WINDOW_PICTURES).map(move |index| (index as f64 + 0.5).mul_add(sample, start)))
        .collect()
}

/// The first picture of each second.
fn scene_times(duration: f64) -> impl Iterator<Item = f64> {
    let spacing = SCENE_SECONDS.max(duration / MAX_SCENES as f64);
    let count = ((duration / spacing).ceil().max(1.0) as usize).min(MAX_SCENES);
    (0..count).map(move |index| index as f64 * spacing)
}

/// A picture of the video, which may stand for several moments.
struct Sample {
    picture: SmallPicture,
    size: (u32, u32),
}

/// Time and picture by the number of the moment.
type Samples = BTreeMap<usize, (f64, Arc<Sample>)>;

struct Sampler(Mutex<Samples>);

impl Viewer for Sampler {
    type View = Arc<Sample>;

    fn view(&self, track: &Track, frame: &Frame) -> Arc<Sample> {
        let orientation = track.video().map_or(Orientation::UPRIGHT, |video| video.orientation);
        Arc::new(Sample {
            picture: SmallPicture::new(frame, orientation),
            size: (frame.width, frame.height),
        })
    }

    fn take(&self, index: usize, _wanted: f64, shown: Option<&(f64, Arc<Sample>)>) -> bool {
        if let Some(sample) = shown {
            let mut samples = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            samples.insert(index, sample.clone());
        }
        true
    }
}

fn sample(
    reader: &mut VideoReader<'_>,
    data: &[u8],
    moments: &Moments,
    options: &SignatureOptions,
    share: f64,
) -> Result<Samples> {
    let sampler = Sampler(Mutex::default());
    let pictures = PictureOptions {
        limits: options.limits,
        control: options.control.part(share),
        threads: options.threads.clone(),
        ..PictureOptions::default()
    };
    look_with(reader, data, moments, &pictures, &sampler)?;
    Ok(sampler.0.into_inner().unwrap_or_else(PoisonError::into_inner))
}

fn bars_of(samples: &Samples, options: &SignatureOptions) -> Bars {
    if options.ignore_bars {
        Bars::common(samples.values().map(|(_, sample)| &sample.picture))
    } else {
        Bars::NONE
    }
}

/// A moment for which nothing could be decoded gets the picture before it.
fn hash_windows(samples: &Samples, options: &SignatureOptions) -> Vec<WindowBits> {
    let count = options.windows;
    let bars = bars_of(samples, options);
    let mut known = samples
        .iter()
        .map(|(&index, (_, sample))| (index, sample.picture.hashed(bars)))
        .peekable();
    let mut last = known.peek().map_or(EMPTY_PICTURE, |(_, picture)| *picture);
    let mut windows = Vec::with_capacity(count);
    for window in 0..count {
        let pictures = array::from_fn(|place| {
            if let Some((_, picture)) = known.next_if(|&(index, _)| index == window * WINDOW_PICTURES + place) {
                last = picture;
            }
            last
        });
        windows.push(WindowBits::of_window(&pictures));
    }
    windows
}

fn scenes(samples: &Samples, start: f64, options: &SignatureOptions) -> Vec<Scene> {
    let bars = bars_of(samples, options);
    let mut last = None;
    let new = samples.values().filter(|(time, _)| last.replace(*time) != Some(*time));
    let scenes = new.map(|(seconds, sample)| Scene {
        seconds: (*seconds - start) as f32,
        bits: PictureBits::of_picture(&sample.picture.hashed(bars)),
    });
    scenes.filter(|scene| scene.bits.tells_something()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_cover_the_video_without_its_start() {
        let times = window_times(120.0, &SignatureOptions::default());
        assert_eq!(times.len(), 5 * WINDOW_PICTURES);
        assert!(times[0] >= 15.0 && times[0] < 15.5);
        assert!(times.iter().all(|&time| time < 120.0));
        assert!(times[times.len() - 1] > 119.0);
    }

    #[test]
    fn odd_lengths_stay_in_range() {
        for duration in [0.0, 0.05, 1.0, 7.0] {
            let times = window_times(duration, &SignatureOptions::default());
            assert!(times.iter().all(|&time| (0.0..=duration.max(0.1)).contains(&time)));
        }
    }
}
