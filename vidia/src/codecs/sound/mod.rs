//! Checks of sound packets. No sound is decoded: AAC is read code by code, frames of AC-3 and FLAC carry a checksum, those of MPEG tell in front what is in them.

#[cfg(all(feature = "check", feature = "sound"))]
mod aac;
#[cfg(all(feature = "check", feature = "sound"))]
mod aac_tables;
#[cfg(any(
    all(feature = "check", feature = "sound"),
    feature = "convert",
    all(feature = "rewrite", any(feature = "mpegts", feature = "mpegps"))
))]
pub(crate) mod ac3;
#[cfg(any(
    feature = "mpegts",
    feature = "mpegps",
    feature = "convert",
    all(feature = "repair", feature = "sound", feature = "mp4")
))]
pub(crate) mod dts;
#[cfg(all(feature = "check", feature = "sound"))]
mod frames;
#[cfg(any(
    all(feature = "check", feature = "sound"),
    feature = "convert",
    all(feature = "rewrite", any(feature = "mpegts", feature = "mpegps"))
))]
pub(crate) mod headers;
#[cfg(all(feature = "check", feature = "sound"))]
mod mpeg;
#[cfg(all(
    feature = "repair",
    feature = "sound",
    feature = "mp4",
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
pub(crate) mod search;
#[cfg(all(feature = "check", feature = "sound"))]
mod stream;
#[cfg(feature = "convert")]
pub(crate) mod vorbis;

#[cfg(all(feature = "check", feature = "sound"))]
use crate::media::{AudioCodec, TrackKind};
#[cfg(feature = "check")]
use crate::{
    error::{Error, Result},
    media::{Packet, Track},
};

/// Damage in a packet, which may show only when a later one comes.
#[cfg(feature = "check")]
pub(crate) struct Broken {
    pub(crate) error: Error,
    /// Offset of the packet.
    pub(crate) packet: u64,
}

/// What is wrong with a packet.
#[cfg(all(feature = "check", feature = "sound"))]
type Fault = &'static str;

#[cfg(all(feature = "check", feature = "sound"))]
enum Rules {
    Aac(aac::Config),
    Ac3,
    Flac,
    Mpeg(mpeg::Mpeg),
    /// Only looked at for lost content.
    Unread,
    Stream {
        stream: stream::Stream,
        /// Bytes in front of the data of each packet.
        header: usize,
        is_thorough: bool,
    },
}

#[cfg(all(feature = "check", feature = "sound"))]
impl Rules {
    fn stream(frames: impl stream::Frames + 'static, header: usize, is_thorough: bool) -> Self {
        Self::Stream {
            stream: stream::Stream::new(frames),
            header,
            is_thorough,
        }
    }
}

/// For codecs whose packets are not read: lost sectors leave zeros, which no encoder writes.
#[cfg(all(feature = "check", feature = "sound"))]
fn check_content(packet: &[u8]) -> frames::Checked {
    /// Shorter packets of zeros may stand for silence.
    const ENOUGH: usize = 64;
    if packet.len() >= ENOUGH && packet.iter().all(|&byte| byte == 0) {
        Err(("coded sound: only zeros", 0))
    } else {
        Ok(())
    }
}

/// Number of the stream, count of frames and place of the first one that starts in the packet.
#[cfg(all(feature = "check", feature = "sound"))]
const DVD_HEADER: usize = 4;

/// Checks the packets of one track.
#[cfg(all(feature = "check", feature = "sound"))]
pub(crate) struct SoundChecker {
    rules: Rules,
}

#[cfg(all(feature = "check", feature = "sound"))]
impl SoundChecker {
    /// `None` for codecs whose packets cannot be checked.
    pub(crate) fn new(track: &Track) -> Option<Self> {
        let TrackKind::Audio { codec, .. } = track.kind else {
            return None;
        };
        let rules = match codec {
            AudioCodec::Aac => Rules::Aac(aac::Config::parse(&track.codec_config)?),
            AudioCodec::Ac3 => Rules::Ac3,
            AudioCodec::Flac => Rules::Flac,
            AudioCodec::AacStream => Rules::stream(stream::Adts, 0, true),
            AudioCodec::Ac3Stream => Rules::stream(stream::Ac3, 0, true),
            AudioCodec::Ac3Dvd => Rules::stream(stream::Ac3, DVD_HEADER, true),
            AudioCodec::Mpeg => Rules::Mpeg(mpeg::Mpeg::default()),
            AudioCodec::MpegStream => Rules::stream(mpeg::Mpeg::default(), 0, false),
            AudioCodec::Opus | AudioCodec::Vorbis | AudioCodec::Dts => Rules::Unread,
            AudioCodec::Other => return None,
        };
        Some(Self { rules })
    }

    /// Whether something was there to check; some containers have to be searched for frames.
    pub(crate) const fn has_checked(&self) -> bool {
        match &self.rules {
            Rules::Stream { stream, .. } => stream.has_frames,
            _ => true,
        }
    }

    /// Whether damage anywhere in the packets is likely to be found.
    pub(crate) const fn is_thorough(&self) -> bool {
        match &self.rules {
            Rules::Aac(_) | Rules::Ac3 | Rules::Flac => true,
            Rules::Mpeg(_) | Rules::Unread => false,
            Rules::Stream { is_thorough, .. } => *is_thorough,
        }
    }

    /// Whether a packet passes only when nothing of its last frame is missing.
    #[cfg(all(feature = "mp4", feature = "repair"))]
    pub(crate) const fn finds_ends(&self) -> bool {
        matches!(self.rules, Rules::Aac(_) | Rules::Ac3 | Rules::Flac | Rules::Mpeg(_))
    }

    pub(crate) fn check(&mut self, packet: &Packet<'_>) -> Result<(), Broken> {
        if let (Rules::Aac(config), Some(new)) = (&mut self.rules, &packet.new_config) {
            *config = aac::Config::parse(new).ok_or_else(|| Broken {
                error: Error::Unsupported("kind of AAC".to_owned()),
                packet: packet.offset,
            })?;
        }
        // empty packets stand for gaps
        if packet.data.is_empty() {
            return Ok(());
        }
        let result = match &mut self.rules {
            Rules::Aac(config) => aac::check(config, &packet.data).map_err(|what| (what, 0)),
            Rules::Ac3 => frames::check_ac3(&packet.data),
            Rules::Flac => frames::check_flac(&packet.data),
            Rules::Mpeg(rules) => rules.check_packet(&packet.data),
            Rules::Unread => check_content(&packet.data),
            Rules::Stream { stream, header, .. } => {
                let data = packet.data.get(*header..).unwrap_or_default();
                let result = stream.check(data, packet.offset);
                return result.map_err(|(what, offset)| Broken {
                    error: Error::Malformed { what, offset },
                    packet: offset,
                });
            }
        };
        result.map_err(|(what, at)| Broken {
            error: Error::Malformed {
                what,
                offset: packet.offset + at as u64,
            },
            packet: packet.offset,
        })
    }
}

/// Without the feature there is none for any track.
#[cfg(all(feature = "check", not(feature = "sound")))]
pub(crate) struct SoundChecker;

#[cfg(all(feature = "check", not(feature = "sound")))]
#[expect(
    clippy::unused_self,
    clippy::unnecessary_wraps,
    clippy::needless_pass_by_ref_mut,
    reason = "the same interface as with the feature"
)]
impl SoundChecker {
    pub(crate) const fn new(_: &Track) -> Option<Self> {
        None
    }

    pub(crate) const fn is_thorough(&self) -> bool {
        false
    }

    #[cfg(all(feature = "mp4", feature = "repair"))]
    pub(crate) const fn finds_ends(&self) -> bool {
        false
    }

    pub(crate) const fn has_checked(&self) -> bool {
        false
    }

    pub(crate) const fn check(&mut self, _: &Packet<'_>) -> Result<(), Broken> {
        Ok(())
    }
}
