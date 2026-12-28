//! Codecs of Enhanced RTMP, the newer form of FLV, which names them by four letters.

use alloc::vec::Vec;

use super::Role;
use crate::{
    media::{Codec, CodecId},
    samples::{Channels, SampleFormat},
};

/// The first byte and the name of the codec.
pub(super) const EXTENDED_HEADER_BYTES: usize = 5;
/// Enough of a packet for [`NewCodec::duration`].
pub(super) const START_BYTES: usize = 16;
/// The sample rate and channels of codecs that this build cannot read.
const USUAL: (u32, u16) = (48_000, 2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NewCodec {
    Aac,
    Mp3,
    Opus,
    Flac,
    Ac3,
    Eac3,
    Other([u8; 4]),
}

/// What a tag holds, `None` for forms with several tracks or additions, which begin in another way.
pub(super) const fn role_of(first: u8) -> Option<Role> {
    match first & 0xf {
        0 => Some(Role::Config),
        1 => Some(Role::Packet),
        // The end of the sound, and the places of its channels.
        2 | 4 => Some(Role::Other),
        _ => None,
    }
}

impl NewCodec {
    pub(super) const fn of(name: [u8; 4]) -> Self {
        match &name {
            b"mp4a" => Self::Aac,
            b".mp3" => Self::Mp3,
            b"Opus" => Self::Opus,
            b"fLaC" => Self::Flac,
            b"ac-3" => Self::Ac3,
            b"ec-3" => Self::Eac3,
            _ => Self::Other(name),
        }
    }

    #[cfg(feature = "repair")]
    pub(super) const fn name(self) -> [u8; 4] {
        match self {
            Self::Aac => *b"mp4a",
            Self::Mp3 => *b".mp3",
            Self::Opus => *b"Opus",
            Self::Flac => *b"fLaC",
            Self::Ac3 => *b"ac-3",
            Self::Eac3 => *b"ec-3",
            Self::Other(name) => name,
        }
    }

    pub(super) const fn codec(self) -> Codec {
        match self {
            Self::Aac => Codec::Aac,
            Self::Mp3 => Codec::Mp3,
            Self::Opus => Codec::Opus,
            Self::Flac => Codec::Flac,
            Self::Ac3 => Codec::Ac3,
            Self::Eac3 => Codec::Eac3,
            Self::Other(name) => Codec::Other(CodecId::FourCc(name)),
        }
    }

    /// The description as decoders expect it. That of FLAC may begin like a bare file.
    pub(super) fn config(self, config: Vec<u8>) -> Vec<u8> {
        const MARKER_AND_BLOCK_HEADER: usize = 8;
        const INFO_BYTES: usize = 34;
        if self != Self::Flac {
            return config;
        }
        let info = if config.starts_with(b"fLaC") {
            config.get(MARKER_AND_BLOCK_HEADER..).unwrap_or_default()
        } else {
            &config
        };
        info.get(..INFO_BYTES).unwrap_or(info).to_vec()
    }

    /// The sizes of the blocks, the sample rate, the channels and the bits in a description of FLAC.
    pub(super) fn format_of_flac(self, config: &[u8]) -> Option<([u8; 4], [u8; 4])> {
        const RATE_AND_CHANNELS: usize = 10;
        let info = self.config(config.to_vec());
        let sizes = *info.first_chunk()?;
        let [a, b, c, d] = *info.get(RATE_AND_CHANNELS..)?.first_chunk()?;
        // The lower half of the last byte belongs to the number of samples.
        Some((sizes, [a, b, c, d & 0xf0]))
    }

    /// The sample rate, the channels and the kind of the samples, from the description and the first packet.
    pub(super) fn describe(self, config: &[u8], start: &[u8]) -> (u32, Channels, SampleFormat) {
        let of_float = |(sample_rate, channels)| (sample_rate, channels, SampleFormat::F32);
        let known = match self {
            Self::Aac => super::tag::describe_aac(config).map(of_float),
            Self::Mp3 => super::tag::describe_mpeg(start).map(of_float),
            Self::Opus => describe_opus(config).map(of_float),
            Self::Flac => describe_flac(config),
            Self::Ac3 | Self::Eac3 => describe_ac3(start).map(of_float),
            Self::Other(_) => None,
        };
        known.unwrap_or_else(|| of_float((USUAL.0, Channels::new(USUAL.1))))
    }

    /// Whether [`Self::duration`] knows the codec.
    pub(super) const fn tells_durations(self) -> bool {
        match self {
            Self::Opus => cfg!(feature = "opus"),
            Self::Flac => cfg!(feature = "flac"),
            Self::Ac3 | Self::Eac3 => cfg!(feature = "ac3"),
            Self::Aac | Self::Mp3 | Self::Other(_) => false,
        }
    }

    /// Samples in a packet of `len` bytes that begins with `start`, when they are not the same in all packets.
    #[cfg_attr(
        not(feature = "ac3"),
        allow(
            unused_variables,
            clippy::allow_attributes,
            reason = "only some codecs look at the packet"
        )
    )]
    pub(super) fn duration(self, start: &[u8], len: u64) -> Option<u32> {
        match self {
            #[cfg(feature = "opus")]
            Self::Opus => crate::codecs::opus::duration(start),
            #[cfg(feature = "flac")]
            Self::Flac => crate::codecs::flac::FrameHeader::parse(start).map(|header| u32::from(header.block_size)),
            #[cfg(feature = "ac3")]
            Self::Ac3 | Self::Eac3 => crate::codecs::ac3::header::samples_in_packet(start, len),
            _ => None,
        }
    }

    /// Samples at the start that are not to be played.
    #[cfg_attr(not(feature = "opus"), expect(unused_variables, reason = "only Opus tells them"))]
    pub(super) fn delay(self, config: &[u8]) -> u32 {
        match self {
            #[cfg(feature = "opus")]
            Self::Opus => crate::codecs::opus::Head::parse(config).map_or(0, |head| u32::from(head.skip)),
            _ => 0,
        }
    }
}

#[cfg(feature = "opus")]
fn describe_opus(config: &[u8]) -> Option<(u32, Channels)> {
    use crate::codecs::opus;
    let head = opus::Head::parse(config).ok()?;
    Some((opus::SAMPLE_RATE, head.layout()))
}

#[cfg(not(feature = "opus"))]
const fn describe_opus(_config: &[u8]) -> Option<(u32, Channels)> {
    None
}

#[cfg(feature = "flac")]
fn describe_flac(config: &[u8]) -> Option<(u32, Channels, SampleFormat)> {
    use crate::codecs::flac::{StreamInfo, channel_layout};
    let format = StreamInfo::parse(config, 0).ok()?.format;
    let sample_format = SampleFormat::Int { bits: format.bits };
    Some((format.sample_rate, channel_layout(format.channels), sample_format))
}

#[cfg(not(feature = "flac"))]
const fn describe_flac(_config: &[u8]) -> Option<(u32, Channels, SampleFormat)> {
    None
}

#[cfg(feature = "ac3")]
fn describe_ac3(start: &[u8]) -> Option<(u32, Channels)> {
    let group = crate::codecs::ac3::header::Group::parse(start)?;
    Some((group.first.sample_rate, group.channels()))
}

#[cfg(not(feature = "ac3"))]
const fn describe_ac3(_start: &[u8]) -> Option<(u32, Channels)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_descriptions_of_flac_are_the_same() {
        let info = [7; 34];
        let bare = [&b"fLaC\x80\0\0\x22"[..], &info].concat();
        assert_eq!(NewCodec::Flac.config(info.to_vec()), info);
        assert_eq!(NewCodec::Flac.config(bare.clone()), info);
        assert_eq!(NewCodec::Opus.config(bare.clone()), bare);
    }

    #[test]
    fn forms_with_several_tracks_are_not_taken_for_packets() {
        assert_eq!(role_of(0x90), Some(Role::Config));
        assert_eq!(role_of(0x91), Some(Role::Packet));
        assert_eq!(role_of(0x95), None);
        assert_eq!(NewCodec::of(*b"vorb").codec(), Codec::Other(CodecId::FourCc(*b"vorb")));
    }

    #[cfg(feature = "repair")]
    #[test]
    fn names_are_written_as_they_are_read() {
        for name in [*b"mp4a", *b".mp3", *b"Opus", *b"fLaC", *b"ac-3", *b"ec-3", *b"vorb"] {
            assert_eq!(NewCodec::of(name).name(), name);
        }
    }
}
