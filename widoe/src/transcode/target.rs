//! How good or how large the new file shall be, and what that means for its video.

use crate::{
    encode::{EncoderInfo, Quality, Rate},
    error::{Error, Result},
    media::VideoCodec,
};

/// Bits in a byte.
const BYTE: f64 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Target {
    /// Bit rates are those of the video alone.
    Video(Rate),
    /// Bytes of the whole new file with sound and everything else that is copied. The video gets what is left of them.
    FileSize(u64),
    /// Of the bytes of the old video, `0.5` for half of them.
    ShareOfSource(f32),
}

impl Default for Target {
    fn default() -> Self {
        Self::Video(Rate::default())
    }
}

impl From<Rate> for Target {
    fn from(rate: Rate) -> Self {
        Self::Video(rate)
    }
}

impl From<Quality> for Target {
    fn from(quality: Quality) -> Self {
        Self::Video(quality.into())
    }
}

/// What the new file will have in it, the video aside.
#[derive(Debug, Clone, Copy)]
pub(super) struct Makeup {
    /// Seconds that the video is shown.
    pub(super) seconds: f64,
    /// Pictures that will be encoded.
    pub(super) pictures: u64,
    /// Of the old video in the parts that stay.
    pub(super) old_video_bytes: u64,
    /// Of everything that is copied.
    pub(super) copied_bytes: u64,
    pub(super) copied_packets: u64,
}

impl Makeup {
    /// Bytes of the file that are neither pictures nor sound.
    const fn overhead(&self) -> u64 {
        /// Headers and what describes the tracks.
        const START: u64 = 2048;
        /// Size, times and place of a packet, the average of MP4 and Matroska.
        const PACKET: u64 = 12;
        START + (self.pictures + self.copied_packets) * PACKET
    }

    pub(super) fn rate_of_pictures(&self) -> Option<f64> {
        let rate = self.pictures as f64 / self.seconds;
        (rate.is_finite() && rate > 0.0).then_some(rate)
    }

    pub(super) const fn beside_video(&self) -> u64 {
        self.copied_bytes + self.overhead()
    }

    pub(super) fn bits_per_second(&self, bytes: u64) -> u32 {
        let seconds = if self.seconds > 0.0 { self.seconds } else { 1.0 };
        (bytes as f64 * BYTE / seconds).round() as u32
    }

    pub(super) fn bytes(&self, bits_per_second: u32) -> u64 {
        (f64::from(bits_per_second) * self.seconds / BYTE).round() as u64
    }

    /// What the encoder is asked for.
    pub(super) fn rate(&self, target: Target, codec: VideoCodec, never_above_source: bool) -> Result<Rate> {
        let at_most = |bytes: u64| Rate::Bitrate(self.bits_per_second(bytes).max(1));
        let rate = match target {
            Target::Video(rate) => rate,
            Target::FileSize(wanted) => {
                let needed = self.beside_video();
                let left = wanted.checked_sub(needed).filter(|&left| left > 0);
                at_most(left.ok_or(Error::TargetTooSmall { wanted, needed })?)
            }
            Target::ShareOfSource(share) if share > 0.0 => {
                at_most((self.old_video_bytes as f64 * f64::from(share)) as u64)
            }
            Target::ShareOfSource(_) => {
                return Err(Error::TargetTooSmall {
                    wanted: 0,
                    needed: self.beside_video(),
                });
            }
        };
        let info = EncoderInfo::of(codec);
        if let Some(info) = &info {
            info.accepts(rate)?;
        }
        let obeys = info.is_none_or(|info| info.obeys_bitrate);
        Ok(if never_above_source && obeys {
            rate.at_most(self.bits_per_second(self.old_video_bytes).max(1))
        } else {
            rate
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAKEUP: Makeup = Makeup {
        seconds: 10.0,
        pictures: 250,
        old_video_bytes: 1_000_000,
        copied_bytes: 100_000,
        copied_packets: 500,
    };

    fn rate(target: impl Into<Target>, never_above_source: bool) -> Result<Rate> {
        MAKEUP.rate(target.into(), VideoCodec::H264, never_above_source)
    }

    #[test]
    fn a_file_size_leaves_the_video_what_the_others_do_not_need() {
        let needed = MAKEUP.beside_video();
        let wanted = needed + 50_000;
        assert!(matches!(
            rate(Target::FileSize(wanted), false),
            Ok(Rate::Bitrate(40_000))
        ));
        for wanted in [0, 5000, needed] {
            let result = rate(Target::FileSize(wanted), false);
            assert!(matches!(result, Err(Error::TargetTooSmall { .. })), "{result:?}");
        }
    }

    #[test]
    fn the_old_video_is_a_measure() {
        assert!(matches!(
            rate(Target::ShareOfSource(0.5), false),
            Ok(Rate::Bitrate(400_000))
        ));
        rate(Target::ShareOfSource(0.0), false).unwrap_err();
        assert!(matches!(
            rate(Target::ShareOfSource(2.0), true),
            Ok(Rate::Bitrate(800_000))
        ));
        let quality = Quality::default();
        assert!(matches!(
            rate(quality, true),
            Ok(Rate::Capped {
                max_bitrate: 800_000,
                ..
            })
        ));
        assert!(matches!(rate(quality, false), Ok(Rate::Quality(_))));
    }
}
