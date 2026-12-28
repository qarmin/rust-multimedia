//! Tells packets from other bytes, and where they end.

#[cfg(feature = "aac")]
use crate::codecs::aac::{AacConfig, AacDecoder};
#[cfg(feature = "ac3")]
use crate::codecs::ac3::{header::Group, whole_packet};
#[cfg(feature = "alac")]
use crate::codecs::alac::AlacDecoder;
#[cfg(feature = "flac")]
use crate::codecs::flac::{FrameDecoder, StreamFormat, StreamInfo};
#[cfg(feature = "mp3")]
use crate::codecs::mpeg::header::FrameHeader;
use crate::{
    media::{Codec, Track},
    samples::AudioBuffer,
};

/// A packet whose end was found.
#[derive(Debug, Clone, Copy)]
pub(super) struct Length {
    pub(super) bytes: usize,
    /// Samples of one channel, in AAC those of the core.
    pub(super) samples: u32,
}

/// How a place looks where a packet should be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Judgement {
    /// A packet that ends where it should.
    Exact,
    /// A packet that ends earlier.
    Loose,
    Bad,
}

enum Kind {
    #[cfg(feature = "aac")]
    Aac(Box<AacDecoder>),
    #[cfg(feature = "alac")]
    Alac(Box<AlacDecoder>),
    #[cfg(feature = "flac")]
    Flac { frames: FrameDecoder, format: StreamFormat },
    /// With the first header, which all others have to be like.
    #[cfg(feature = "mp3")]
    Mpeg(Option<FrameHeader>),
    /// With the first frame, which all others have to be like.
    #[cfg(feature = "ac3")]
    Ac3(Option<Group>),
    /// Nothing tells the end, but the first byte is the same in nearly all packets.
    Opus(Option<u8>),
}

pub(super) struct Ruler {
    kind: Kind,
    /// More than any packet has.
    pub(super) most_bytes: usize,
    samples: AudioBuffer,
}

impl Ruler {
    /// `None` for codecs whose packets cannot be told from anything else.
    pub(super) fn new(track: &Track) -> Option<Self> {
        const MOST_BYTES_OF_AAC: usize = 768 * 8;
        const MOST_BYTES_OF_MPEG: usize = 1 << 12;
        let (kind, most_bytes) = match track.codec {
            #[cfg(feature = "aac")]
            Codec::Aac => {
                let config = AacConfig::parse(&track.codec_config).ok()?;
                (Kind::Aac(Box::new(AacDecoder::measuring(config))), MOST_BYTES_OF_AAC)
            }
            #[cfg(feature = "alac")]
            Codec::Alac => {
                let config = crate::codecs::alac::AlacConfig::parse(&track.codec_config).ok()?;
                let plain = config.frame_samples as usize * usize::from(track.channels.count()) * 4;
                (Kind::Alac(Box::new(AlacDecoder::new(track).ok()?)), plain + (1 << 10))
            }
            #[cfg(feature = "flac")]
            Codec::Flac => {
                let info = StreamInfo::parse(&track.codec_config, 0).ok()?;
                let plain = usize::from(info.max_block) * usize::from(info.format.channels) * 4;
                let frames = FrameDecoder::default();
                (
                    Kind::Flac {
                        frames,
                        format: info.format,
                    },
                    plain + (1 << 10),
                )
            }
            #[cfg(feature = "mp3")]
            Codec::Mp1 | Codec::Mp2 | Codec::Mp3 => (Kind::Mpeg(None), MOST_BYTES_OF_MPEG),
            #[cfg(feature = "ac3")]
            Codec::Ac3 | Codec::Eac3 => (Kind::Ac3(None), Group::MOST_BYTES),
            Codec::Opus => (Kind::Opus(None), 0),
            _ => return None,
        };
        Some(Self {
            kind,
            most_bytes,
            samples: AudioBuffer::default(),
        })
    }

    /// Whether the end of a packet can be found from its start.
    pub(super) const fn can_measure(&self) -> bool {
        !matches!(self.kind, Kind::Opus(_))
    }

    /// Bytes of which one has to be right before a place is worth more than a look.
    #[cfg_attr(
        not(feature = "flac"),
        allow(
            clippy::unused_self,
            clippy::allow_attributes,
            reason = "only frames of FLAC, MPEG audio and AC-3 begin with a mark"
        )
    )]
    pub(super) const fn has_mark(&self) -> bool {
        match self.kind {
            #[cfg(feature = "flac")]
            Kind::Flac { .. } => true,
            #[cfg(feature = "mp3")]
            Kind::Mpeg(_) => true,
            #[cfg(feature = "ac3")]
            Kind::Ac3(_) => true,
            _ => false,
        }
    }

    pub(super) const fn is_opus(&self) -> bool {
        matches!(self.kind, Kind::Opus(_))
    }

    pub(super) const fn expect_first_byte(&mut self, byte: u8) {
        match &mut self.kind {
            Kind::Opus(first) => *first = Some(byte),
            #[cfg(any(
                feature = "aac",
                feature = "alac",
                feature = "flac",
                feature = "mp3",
                feature = "ac3"
            ))]
            _ => {}
        }
    }

    /// Finds the end of a packet at the start of `data`.
    pub(super) fn measure(&mut self, data: &[u8]) -> Option<Length> {
        let samples = &mut self.samples;
        match &mut self.kind {
            #[cfg(feature = "aac")]
            Kind::Aac(decoder) => {
                const FRAME_SAMPLES: u32 = 1024;
                let bytes = decoder.measure(data)?;
                Some(Length {
                    bytes,
                    samples: FRAME_SAMPLES,
                })
            }
            #[cfg(feature = "alac")]
            Kind::Alac(decoder) => {
                let bytes = decoder.measure(data, samples)?;
                Some(Length {
                    bytes,
                    samples: samples.len() as u32,
                })
            }
            #[cfg(feature = "flac")]
            Kind::Flac { frames, format } => {
                let bytes = frames.decode(data, Some(*format), None, samples).ok()?;
                Some(Length {
                    bytes,
                    samples: samples.len() as u32,
                })
            }
            #[cfg(feature = "mp3")]
            Kind::Mpeg(first) => {
                let header = FrameHeader::parse(data)?;
                let bytes = header.frame_bytes(None)?;
                if bytes > data.len() || !first.is_none_or(|first| first.is_same_stream(header)) {
                    return None;
                }
                first.get_or_insert(header);
                Some(Length {
                    bytes,
                    samples: header.samples(),
                })
            }
            #[cfg(feature = "ac3")]
            Kind::Ac3(first) => {
                let (group, bytes, samples) = whole_packet(data)?;
                if !first.is_none_or(|first| first.is_same_stream(&group)) {
                    return None;
                }
                first.get_or_insert(group);
                Some(Length {
                    bytes,
                    samples: samples as u32,
                })
            }
            Kind::Opus(_) => None,
        }
    }

    /// Whether `data` is one packet.
    pub(super) fn judge(&mut self, data: &[u8]) -> Judgement {
        let is_opus = |first: Option<u8>| first.is_some() && data.first().copied() == first;
        if matches!(self.kind, Kind::Opus(first) if is_opus(first)) {
            return Judgement::Exact;
        }
        match self.measure(data) {
            Some(length) if length.bytes == data.len() => Judgement::Exact,
            Some(_) => Judgement::Loose,
            None => Judgement::Bad,
        }
    }
}
