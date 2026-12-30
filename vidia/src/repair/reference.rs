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
    media::{TimeBase, VideoCodec},
};

/// Rates such as 29.97 are multiples of 1000/1001.
const NTSC: (f64, u32) = (1000.0 / 1001.0, 1001);
const TICKS: u32 = 1000;
const TOLERANCE: f64 = 0.002;

/// Description of the video of an intact file, and of its sound where that is AAC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub(super) codec: VideoCodec,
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
            codec: video.codec,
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
