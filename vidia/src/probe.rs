//! What a file is, without decoding any of it.
//!
//! ```no_run
//! # #[cfg(feature = "mmap")]
//! # fn main() -> Result<(), vidia::Error> {
//! use vidia::{Control, Limits, MappedFile, probe::Probe};
//!
//! let probe = Probe::new(&MappedFile::open("video.mp4")?, Limits::default(), &Control::default())?;
//! if let Some((track, video)) = probe.video() {
//!     println!("{} {}x{}, {:?} pictures a second", video.codec, video.width, video.height, track.frame_rate());
//! }
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "mmap"))]
//! # fn main() {}
//! ```

use std::time::Duration;

pub use crate::media::Scanning;
use crate::{
    Cancel, ContainerFormat, Control, Error, Limits, Result, VideoReader,
    codecs::scanning::ScanningSearch,
    containers::{self, Demuxer},
    media::{Track, TrackKind, VideoTrack},
    video_reader::USUAL_DELAY,
};

/// See [`Probe::video_properties`].
#[derive(Debug, Clone, PartialEq)]
pub struct VideoProperties {
    pub codec: crate::media::VideoCodec,
    /// As stored, before the rotation is applied.
    pub width: u32,
    pub height: u32,
    /// Frames per second, counted from the packets, as the container announces it or that of the first pictures.
    pub frame_rate: Option<f64>,
    /// Bits per second of the video, or of the whole file with its sound where the container does not tell them apart.
    pub bitrate: Option<u64>,
    pub duration: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Probe {
    pub format: ContainerFormat,
    /// As the container tells it. [`measure`](Self::measure) finds it where that says nothing.
    pub duration: Option<Duration>,
    /// How long pictures and sound last. Less than [`duration`](Self::duration) where the first of them come late, as in the
    /// recording of a stream that had run for hours.
    pub shown: Option<Duration>,
    pub tracks: Vec<Track>,
    /// Bytes.
    pub size: u64,
}

/// Pictures shown before some that are stored earlier: of the last ones that were read not all others are known yet.
const REORDERED: usize = 16;

/// From the times of the first packets, for containers that do not tell the rate.
fn rate_of_first_pictures(demuxer: &mut dyn Demuxer<'_>, track: &Track) -> Option<f64> {
    const PICTURES: usize = 32 + REORDERED;
    /// With those of other tracks and those that cannot be read.
    const MOST_PACKETS: usize = 1000;
    let mut times = Vec::with_capacity(PICTURES);
    let mut is_all = false;
    for _ in 0..MOST_PACKETS {
        match demuxer.next_packet() {
            Ok(Some(packet)) if packet.track == track.id => times.extend(packet.pts),
            Ok(None) => {
                is_all = true;
                break;
            }
            Err(Error::Cancelled) => break,
            _ => {}
        }
        if times.len() == PICTURES {
            break;
        }
    }
    let (steps, span) = steps_and_span(times, is_all)?;
    Some(steps as f64 / track.time_base.seconds(span))
}

/// When the first picture or sound comes, if that is much later than files usually start. Leaves the demuxer at the start.
fn late_start(demuxer: &mut dyn Demuxer<'_>, tracks: &[Track], cancel: &Cancel) -> Result<Option<f64>> {
    /// With those that cannot be read.
    const MOST_PACKETS: usize = 1024;
    let mut waiting: Vec<&Track> = tracks
        .iter()
        .filter(|track| !matches!(track.kind, TrackKind::Other))
        .collect();
    let mut start: Option<f64> = None;
    for _ in 0..MOST_PACKETS {
        cancel.check()?;
        let packet = match demuxer.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(_) => continue,
        };
        let Some(place) = waiting.iter().position(|track| track.id == packet.track) else {
            continue;
        };
        let Some(pts) = packet.pts else { continue };
        let time = waiting.swap_remove(place).time_base.seconds(pts);
        start = Some(start.map_or(time, |start| start.min(time)));
        if time <= USUAL_DELAY || waiting.is_empty() {
            break;
        }
    }
    demuxer.rewind();
    Ok(start.filter(|&start| start > USUAL_DELAY))
}

/// Pictures behind the first one, and the ticks they take.
fn steps_and_span(mut times: Vec<i64>, is_all: bool) -> Option<(usize, i64)> {
    times.sort_unstable();
    times.dedup();
    if !is_all {
        times.truncate(times.len().saturating_sub(REORDERED).max(2));
    }
    let steps = times.len().checked_sub(1).filter(|&steps| steps > 0)?;
    Some((steps, times.last()?.saturating_sub(*times.first()?)))
}

/// Whether the first video track is interlaced, from its first packets and without decoding them, or from the container where
/// they do not tell. `None` when neither does.
pub fn scanning(data: &[u8], limits: Limits, control: &Control) -> Result<Option<Scanning>> {
    let found = scanning_of_track(data, None, limits, control.flag())?;
    control.finish();
    Ok(found)
}

/// Of the video track with this number, or of the first one.
pub(crate) fn scanning_of_track(
    data: &[u8],
    number: Option<u32>,
    limits: Limits,
    cancel: &Cancel,
) -> Result<Option<Scanning>> {
    const PICTURES: usize = 32;
    /// With those of other tracks and those that cannot be read.
    const MOST_PACKETS: usize = 1000;
    let mut demuxer = containers::open(data, limits, cancel)?;
    let wanted = |track: &&Track| track.video().is_some() && number.is_none_or(|number| track.id == number);
    let Some(track) = demuxer.info().tracks.iter().find(wanted).cloned() else {
        return Ok(None);
    };
    let mut search = ScanningSearch::new(&track);
    let mut found = search.before_packets();
    let mut pictures = 0;
    for _ in 0..MOST_PACKETS {
        if found.is_some() || pictures == PICTURES {
            break;
        }
        match demuxer.next_packet() {
            Ok(Some(packet)) if packet.track == track.id => {
                found = search.add(&packet);
                pictures += 1;
            }
            Ok(None) => break,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            _ => {}
        }
    }
    let of_container = track.video().and_then(|video| video.scanning);
    Ok(Scanning::or_of_container(
        found.or_else(|| search.finish()),
        of_container,
    ))
}

impl Probe {
    /// Reads the headers and the index of a file, a few pages of it in most containers. Where nothing tells the frame rate,
    /// it is that of the first pictures.
    pub fn new(data: &[u8], limits: Limits, control: &Control) -> Result<Self> {
        let probe = Self::read(data, limits, control)?;
        control.finish();
        Ok(probe)
    }

    fn read(data: &[u8], limits: Limits, control: &Control) -> Result<Self> {
        let format = ContainerFormat::detect(data).ok_or(Error::UnknownFormat)?;
        let mut demuxer = containers::open(data, limits, control.flag())?;
        let info = demuxer.info().clone();
        let mut probe = Self {
            format,
            duration: info.duration,
            shown: info.duration,
            tracks: info.tracks,
            size: data.len() as u64,
        };
        if probe.has_length() {
            probe.shown = probe.length_shown(&mut *demuxer, data, limits, control.flag())?;
        }
        let video = probe.tracks.iter_mut().find(|track| track.video().is_some());
        if let Some(track) = video.filter(|track| track.frame_rate().is_none()) {
            track.nominal_frame_rate = rate_of_first_pictures(&mut *demuxer, track);
        }
        Ok(probe)
    }

    /// The same, and all packets of the video are read when nothing else tells how long it is.
    pub fn measure(data: &[u8], limits: Limits, control: &Control) -> Result<Self> {
        let mut probe = Self::read(data, limits, control)?;
        if !probe.has_length() && probe.video().is_some() {
            let seconds = VideoReader::open(data, limits, control.flag())?.duration()?;
            probe.duration = Duration::try_from_secs_f64(seconds)
                .ok()
                .filter(|duration| !duration.is_zero());
            let mut demuxer = containers::open(data, limits, control.flag())?;
            probe.shown = probe.length_shown(&mut *demuxer, data, limits, control.flag())?;
        }
        control.finish();
        Ok(probe)
    }

    fn has_length(&self) -> bool {
        self.duration.is_some_and(|duration| !duration.is_zero())
    }

    fn length_shown(
        &self,
        demuxer: &mut dyn Demuxer<'_>,
        data: &[u8],
        limits: Limits,
        cancel: &Cancel,
    ) -> Result<Option<Duration>> {
        let Some(start) = late_start(demuxer, &self.tracks, cancel)? else {
            return Ok(self.duration);
        };
        let extent = VideoReader::open(data, limits, cancel).and_then(|mut reader| reader.extent());
        let length = match extent {
            Ok(extent) => Duration::try_from_secs_f64(extent.end - start).ok(),
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(_) => None,
        };
        Ok(length.filter(|length| !length.is_zero()).or(self.duration))
    }

    /// The first video track.
    pub fn video(&self) -> Option<(&Track, &VideoTrack)> {
        self.tracks.iter().find_map(|track| Some((track, track.video()?)))
    }

    /// What programs show about a video: codec, size, frame rate and bit rate of the first video track.
    pub fn video_properties(&self) -> Option<VideoProperties> {
        let (track, video) = self.video()?;
        Some(VideoProperties {
            codec: video.codec,
            width: video.width,
            height: video.height,
            frame_rate: track.frame_rate(),
            bitrate: track.bitrate().or_else(|| self.bitrate()),
            duration: self.duration,
        })
    }

    /// Bits per second of the whole file, sound included, while something is [shown](Self::shown).
    pub fn bitrate(&self) -> Option<u64> {
        const BITS: f64 = 8.0;
        let seconds = self.shown?.as_secs_f64();
        (seconds > 0.0).then(|| (self.size as f64 * BITS / seconds) as u64)
    }
}

#[cfg(all(
    test,
    feature = "mp4",
    feature = "mkv",
    feature = "h264",
    feature = "hevc",
    feature = "mpeg2",
    feature = "prores"
))]
mod tests {
    use super::*;

    #[expect(
        clippy::unwrap_used,
        reason = "clippy does not see that this helper belongs to tests"
    )]
    fn scanning_of(data: &[u8]) -> Option<Scanning> {
        scanning(data, Limits::default(), &Control::default()).unwrap()
    }

    #[test]
    fn pictures_that_were_not_read_yet_leave_the_rate_alone() {
        // groups of eight whose last picture is stored first
        let stored = (0..6).flat_map(|group| [8, 4, 2, 1, 3, 6, 5, 7].map(|place| group * 8 + place));
        let mut times: Vec<i64> = stored.collect();
        assert_eq!(steps_and_span(times.clone(), true), Some((47, 47)));
        times.truncate(41);
        assert_eq!(steps_and_span(times.clone(), false), Some((24, 24)));
        assert_eq!(steps_and_span(times, true), Some((40, 47)));
        assert_eq!(steps_and_span(vec![0, 3], false), Some((1, 3)));
        assert_eq!(steps_and_span(vec![5], true), None);
    }

    #[test]
    fn fields_are_noticed() {
        let interlaced = |top_first| Some(Scanning::Interlaced { top_first });
        let progressive = Some(Scanning::Progressive);
        let samples: [(&[u8], _); 7] = [
            (include_bytes!("../tests/corpus/h264/main_cabac_b.mp4"), progressive),
            (
                include_bytes!("../tests/corpus/h264/interlaced_constrained.mp4"),
                interlaced(Some(true)),
            ),
            (
                include_bytes!("../tests/corpus/h264/interlaced_cavlc.mp4"),
                interlaced(Some(false)),
            ),
            (include_bytes!("../tests/corpus/hevc/main.mp4"), progressive),
            (include_bytes!("../tests/corpus/mpeg2/simple.mkv"), progressive),
            (include_bytes!("../tests/corpus/prores/proxy.mov"), progressive),
            (
                include_bytes!("../tests/corpus/prores/interlaced.mov"),
                interlaced(Some(true)),
            ),
        ];
        for (index, (data, wanted)) in samples.into_iter().enumerate() {
            assert_eq!(scanning_of(data), wanted, "sample {index}");
        }
        let fields = scanning_of(include_bytes!("../tests/corpus/mpeg2/interlaced.mkv"));
        assert!(matches!(fields, Some(Scanning::Interlaced { .. })), "{fields:?}");
        // of Motion JPEG only the container tells it
        let mut pictures = include_bytes!("../tests/corpus/mjpeg/yuv422.mov").to_vec();
        assert_eq!(scanning_of(&pictures), progressive);
        let fields = pictures.windows(4).position(|kind| kind == b"fiel").unwrap() + 4;
        pictures[fields..fields + 2].copy_from_slice(&[2, 14]);
        assert_eq!(scanning_of(&pictures), interlaced(Some(false)));
    }
}
