//! What an intact file tells about others of the same origin.

#[cfg(all(
    feature = "mp4",
    feature = "sound",
    any(
        feature = "h264",
        feature = "hevc",
        feature = "dnxhd",
        feature = "mjpeg",
        feature = "prores",
        feature = "h263",
        feature = "av1"
    )
))]
use super::sound::ReferenceSound;
use crate::{
    containers,
    error::{Error, Result},
    limits::{Cancel, Limits},
    media::{TimeBase, VideoCodec, VideoTrack},
};

/// Rates such as 29.97 are multiples of 1000/1001.
const NTSC: (f64, u32) = (1000.0 / 1001.0, 1001);
const TICKS: u32 = 1000;
const TOLERANCE: f64 = 0.002;

/// Description of the video of an intact file, and of its sound where that is AAC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub(super) video: VideoTrack,
    pub(super) config: Vec<u8>,
    pub(super) frame_time: TimeBase,
    #[cfg(all(
        feature = "mp4",
        feature = "sound",
        any(
            feature = "h264",
            feature = "hevc",
            feature = "dnxhd",
            feature = "mjpeg",
            feature = "prores",
            feature = "h263",
            feature = "av1"
        )
    ))]
    pub(super) sound: Option<ReferenceSound>,
}

impl Reference {
    pub fn new(data: &[u8], limits: Limits) -> Result<Self> {
        let demuxer = containers::open(data, limits, &Cancel::default())?;
        let tracks = &demuxer.info().tracks;
        let (track, video) = tracks
            .iter()
            .find_map(|track| track.video().map(|video| (track, video)))
            .ok_or_else(|| Error::Unsupported("a reference without video".to_owned()))?;
        #[cfg(all(
            feature = "mp4",
            feature = "sound",
            any(
                feature = "h264",
                feature = "hevc",
                feature = "dnxhd",
                feature = "mjpeg",
                feature = "prores",
                feature = "h263",
                feature = "av1"
            )
        ))]
        let sound = tracks.iter().find_map(|track| match track.kind {
            crate::media::TrackKind::Audio { codec, .. } => ReferenceSound::new(&track.codec_config, codec),
            _ => None,
        });
        Ok(Self {
            #[cfg(all(
                feature = "mp4",
                feature = "sound",
                any(
                    feature = "h264",
                    feature = "hevc",
                    feature = "dnxhd",
                    feature = "mjpeg",
                    feature = "prores",
                    feature = "h263",
                    feature = "av1"
                )
            ))]
            sound,
            video: *video,
            config: track.codec_config.clone(),
            frame_time: frame_time(track.frame_rate().unwrap_or(0.0)),
        })
    }

    #[cfg(all(
        feature = "mp4",
        feature = "sound",
        any(
            feature = "h264",
            feature = "hevc",
            feature = "dnxhd",
            feature = "mjpeg",
            feature = "prores",
            feature = "h263",
            feature = "av1"
        )
    ))]
    pub(super) const fn sound(&self) -> Option<&ReferenceSound> {
        self.sound.as_ref()
    }
}

/// Places of the references with pictures of this codec, of those with the same size if there are any.
pub(super) fn with_codec(references: &[Reference], codec: VideoCodec, size: (u32, u32)) -> Vec<usize> {
    let has_size = |reference: &Reference| (reference.video.width, reference.video.height) == size;
    let of_codec = references.iter().enumerate();
    let of_codec: Vec<_> = of_codec
        .filter(|(_, reference)| reference.video.codec == codec)
        .collect();
    let is_any = !of_codec.iter().any(|(_, reference)| has_size(reference));
    let fitting = of_codec
        .into_iter()
        .filter(|(_, reference)| is_any || has_size(reference));
    fitting.map(|(place, _)| place).collect()
}

/// What only a container knows of the pictures, when they are of the same kind and size.
pub(super) fn dressed(video: VideoTrack, reference: &Reference) -> Option<VideoTrack> {
    let given = reference.video;
    let is_same = (given.codec, given.width, given.height) == (video.codec, video.width, video.height);
    is_same.then(|| VideoTrack {
        scanning: video.scanning.or(given.scanning),
        ..given
    })
}

/// Of one picture, exact for the usual rates.
pub(super) fn frame_time(rate: f64) -> TimeBase {
    const DEFAULT: TimeBase = TimeBase::new(1, 25);
    const PLAUSIBLE: std::ops::RangeInclusive<f64> = 1.0..=1000.0;
    if !PLAUSIBLE.contains(&rate) {
        return DEFAULT;
    }
    let (ratio, ticks) = NTSC;
    let whole = (rate / ratio).round();
    if (rate - rate.round()).abs() > TOLERANCE && (rate - whole * ratio).abs() < TOLERANCE {
        return TimeBase::new(ticks, whole as u32 * TICKS);
    }
    TimeBase::new(TICKS, (rate * f64::from(TICKS)).round() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usual_rates_are_exact() {
        assert_eq!(frame_time(29.9697), TimeBase::new(1001, 30_000));
        assert_eq!(frame_time(23.976), TimeBase::new(1001, 24_000));
        assert_eq!(frame_time(25.0), TimeBase::new(1000, 25_000));
        assert_eq!(frame_time(0.0), TimeBase::new(1, 25));
    }
}
