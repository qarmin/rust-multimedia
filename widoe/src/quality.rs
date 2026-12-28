//! How far a video is from another one that should show the same, picture by picture: what an encoder made of it.
//!
//! ```no_run
//! use widoe::quality::{QualityOptions, compare_videos};
//!
//! # fn main() -> widoe::Result<()> {
//! # let (original, encoded) = (Vec::<u8>::new(), Vec::<u8>::new());
//! let report = compare_videos(&original, &encoded, &QualityOptions::default(), |_, _| {})?;
//! if let Some(quality) = report.quality.all {
//!     println!("{:.2} dB, SSIM {:.4}", quality.psnr, quality.ssim);
//! }
//! # Ok(())
//! # }
//! ```

mod samples;
mod turning;

use std::cmp::Ordering;

use self::samples::{Sums, compare_frames, in_size_of, qualities};
use crate::{
    Threads, VideoReader,
    control::{Control, Stage, Unit},
    error::Result,
    limits::Limits,
    media::{Frame, Orientation},
};

/// Rate assumed for videos that tell none.
const DEFAULT_FRAME_RATE: f64 = 25.0;

/// Which pictures of two videos belong together.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Pairing {
    /// Those shown at the same time after the first picture, so that one left out does not shift all behind it.
    #[default]
    Time,
    /// Those with the same number, for videos whose times are wrong or missing.
    Order,
}

#[derive(Debug, Clone, Default)]
pub struct QualityOptions {
    pub pairing: Pairing,
    /// Brings the pictures of the second video to the size of those of the first one, as a screen does that shows both.
    /// Otherwise videos of different sizes are refused.
    pub evens_sizes: bool,
    pub limits: Limits,
    pub threads: Threads,
    pub control: Control,
}

/// How near samples are to those they are compared with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quality {
    /// Peak signal to noise ratio in decibels, infinite for equal samples.
    pub psnr: f64,
    /// Structural similarity, 1 for equal samples.
    pub ssim: f64,
}

/// Of one picture or of all together.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Qualities {
    /// Luma and both chroma planes, or green, blue and red. There is none for chroma of another subsampling.
    pub planes: [Option<Quality>; 3],
    /// Of all samples, whichever plane they are in. `None` when nothing was compared.
    pub all: Option<Quality>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct QualityReport {
    /// Pictures that were compared.
    pub pictures: u64,
    /// Pictures without one in the other video.
    pub only_in_first: u64,
    pub only_in_second: u64,
    /// Packets of both videos that could not be decoded.
    pub skipped_packets: u64,
    /// The errors of all pictures added up, not the mean of their decibels.
    pub quality: Qualities,
    /// The picture with the lowest PSNR and its time in the first video in seconds.
    pub worst: Option<(f64, Qualities)>,
}

/// One of the videos with its next picture.
struct Side<'a> {
    reader: VideoReader<'a>,
    /// Time of its first picture.
    start: Option<f64>,
    next: Option<(f64, Frame)>,
}

impl<'a> Side<'a> {
    fn open(data: &'a [u8], options: &QualityOptions, threads: usize) -> Result<Self> {
        let mut reader = VideoReader::open(data, options.limits, options.control.flag())?;
        reader.set_threads(threads);
        Ok(Self {
            reader,
            start: None,
            next: None,
        })
    }

    fn take(&mut self) -> Result<Option<(f64, Frame)>> {
        let next = match self.next.take() {
            Some(next) => Some(next),
            None => self.reader.next_frame()?,
        };
        if let Some((time, _)) = &next {
            self.start.get_or_insert(*time);
        }
        Ok(next)
    }

    fn since_start(&self, time: f64) -> f64 {
        time - self.start.unwrap_or(time)
    }

    fn orientation(&self) -> Orientation {
        let video = self.reader.track().video();
        video.map_or(Orientation::UPRIGHT, |video| video.orientation)
    }

    fn frame_rate(&self) -> Option<f64> {
        self.reader.track().frame_rate().filter(|&rate| rate > 0.0)
    }

    /// Zero when the file does not tell.
    fn expected_pictures(&self) -> u64 {
        let seconds = self
            .reader
            .track()
            .duration
            .map_or(0.0, |duration| duration.as_secs_f64());
        (seconds * self.frame_rate().unwrap_or(DEFAULT_FRAME_RATE)) as u64
    }
}

/// Which of two pictures comes first, or `Equal` when they are shown together.
fn order_of(one: f64, other: f64, tolerance: f64) -> Ordering {
    if (one - other).abs() <= tolerance {
        Ordering::Equal
    } else {
        one.total_cmp(&other)
    }
}

/// Compares the first video tracks of two files and calls back with the time in the first one and the result of every
/// pair of pictures.
///
/// A lower bit depth is lifted to the higher one, and samples of the limited range to the full one when the other video has
/// that. When players turn the two videos in different ways, the pictures of the second one are turned to lie like those of
/// the first.
pub fn compare_videos(
    first: &[u8],
    second: &[u8],
    options: &QualityOptions,
    mut each: impl FnMut(f64, &Qualities),
) -> Result<QualityReport> {
    let helpers = options.threads.borrow_all();
    let threads = helpers.with_own();
    let mut first = Side::open(first, options, threads)?;
    let mut second = Side::open(second, options, threads)?;
    let orientation = second.orientation().relative_to(first.orientation());
    let rates = [first.frame_rate(), second.frame_rate()].into_iter().flatten();
    let rate = rates.reduce(f64::max).unwrap_or(DEFAULT_FRAME_RATE);
    let tolerance = match options.pairing {
        Pairing::Time => 0.5 / rate,
        Pairing::Order => f64::INFINITY,
    };
    let expected = first.expected_pictures();
    let meter = options.control.stage(Stage::Comparing, Unit::Pictures, expected, 1.0);

    let mut report = QualityReport::default();
    let mut total = [Sums::default(); 3];
    let mut lowest = f64::INFINITY;
    let mut scaler = None;
    loop {
        meter.check()?;
        let (one, other) = match (first.take()?, second.take()?) {
            (Some(one), Some(other)) => (one, other),
            (Some(_), None) => {
                report.only_in_first += 1;
                meter.add(1);
                continue;
            }
            (None, Some(_)) => {
                report.only_in_second += 1;
                continue;
            }
            (None, None) => break,
        };
        match order_of(first.since_start(one.0), second.since_start(other.0), tolerance) {
            Ordering::Less => {
                report.only_in_first += 1;
                second.next = Some(other);
            }
            Ordering::Greater => {
                report.only_in_second += 1;
                first.next = Some(one);
                continue;
            }
            Ordering::Equal => {
                let mut frame = turning::turned(other.1, orientation);
                if options.evens_sizes {
                    frame = in_size_of(&one.1, frame, &mut scaler);
                }
                let sums = compare_frames(&one.1, &frame, threads)?;
                let picture = qualities(&sums);
                for (total, sum) in total.iter_mut().zip(sums) {
                    *total += sum;
                }
                report.pictures += 1;
                let psnr = picture.all.map_or(f64::INFINITY, |quality| quality.psnr);
                if report.worst.is_none() || psnr < lowest {
                    lowest = psnr;
                    report.worst = Some((one.0, picture));
                }
                each(one.0, &picture);
            }
        }
        meter.add(1);
    }
    report.quality = qualities(&total);
    report.skipped_packets = first.reader.skipped_packets() + second.reader.skipped_packets();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_pair_by_time() {
        assert_eq!(order_of(0.040, 0.0417, 0.02), Ordering::Equal);
        assert_eq!(order_of(0.040, 0.080, 0.02), Ordering::Less);
        assert_eq!(order_of(0.120, 0.080, 0.02), Ordering::Greater);
        assert_eq!(order_of(9.0, 1.0, f64::INFINITY), Ordering::Equal);
    }

    #[cfg(all(feature = "mp4", feature = "h264"))]
    #[test]
    fn a_video_equals_itself() {
        let movie = include_bytes!("../tests/corpus/h264/main_cabac_b.mp4");
        let mut times = Vec::new();
        let options = QualityOptions::default();
        let report = compare_videos(movie, movie, &options, |time, _| times.push(time)).unwrap();
        assert!(report.pictures > 1 && times.is_sorted());
        assert_eq!(report.pictures, times.len() as u64);
        assert_eq!((report.only_in_first, report.only_in_second), (0, 0));
        assert!(report.quality.all.unwrap().psnr.is_infinite());
    }
}
