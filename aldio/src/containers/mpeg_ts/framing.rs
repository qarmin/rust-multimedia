//! Puts headers in front of packets that a unit of MPEG-TS cannot hold as they are.

use alloc::vec::Vec;

use super::Codec as Kind;
#[cfg(feature = "pcm")]
use super::{blu_ray::BluRay, pcm_frames::FrameWriter, studio::Studio};
#[cfg(feature = "aac")]
use crate::containers::latm::LatmWriter;
use crate::{
    error::{Error, Result},
    media::{Codec, Track},
};

pub(crate) enum Framing {
    #[cfg(feature = "opus")]
    Opus,
    #[cfg(feature = "aac")]
    Latm(LatmWriter),
    #[cfg(feature = "pcm")]
    BluRay(FrameWriter<BluRay>),
    #[cfg(feature = "pcm")]
    Studio(FrameWriter<Studio>),
}

impl Framing {
    #[cfg_attr(
        not(feature = "pcm"),
        expect(unused_variables, reason = "only PCM comes in two forms")
    )]
    pub(crate) fn new(kind: Kind, track: &Track) -> Result<Self> {
        match track.codec {
            #[cfg(feature = "opus")]
            Codec::Opus => Ok(Self::Opus),
            #[cfg(feature = "aac")]
            Codec::Aac => Ok(Self::Latm(LatmWriter::new(&track.codec_config)?)),
            #[cfg(feature = "pcm")]
            Codec::Pcm(_) if kind == Kind::StudioPcm => FrameWriter::new(track)
                .map(Self::Studio)
                .ok_or_else(|| Error::unsupported("PCM that SMPTE ST 302 does not have")),
            #[cfg(feature = "pcm")]
            Codec::Pcm(_) => FrameWriter::new(track)
                .map(Self::BluRay)
                .ok_or_else(|| Error::unsupported("PCM that Blu-ray does not have")),
            _ => Err(Error::unsupported("the codec of the sound is not part of this build")),
        }
    }

    /// Whether a header can tell that a part of a packet is not to be played.
    pub(crate) const fn can_hide(&self) -> bool {
        match self {
            #[cfg(feature = "opus")]
            Self::Opus => true,
            #[cfg(feature = "aac")]
            Self::Latm(_) => false,
            #[cfg(feature = "pcm")]
            Self::BluRay(_) | Self::Studio(_) => false,
        }
    }

    /// `hidden` are the samples at both ends that are not to be played, for codecs that can tell it.
    #[cfg_attr(
        not(feature = "opus"),
        expect(unused_variables, reason = "only the headers of Opus tell it")
    )]
    #[cfg_attr(
        not(feature = "aac"),
        expect(
            clippy::unnecessary_wraps,
            clippy::needless_pass_by_ref_mut,
            reason = "only packets of AAC may be too long, and only its writer counts them"
        )
    )]
    pub(crate) fn frame(&mut self, packet: &[u8], hidden: (u32, u32)) -> Result<Vec<u8>> {
        match self {
            #[cfg(feature = "opus")]
            Self::Opus => Ok(super::opus::with_header(packet, hidden)),
            #[cfg(feature = "aac")]
            Self::Latm(writer) => writer.frame(packet),
            #[cfg(feature = "pcm")]
            Self::BluRay(writer) => writer.frame(packet),
            #[cfg(feature = "pcm")]
            Self::Studio(writer) => writer.frame(packet),
        }
    }
}
