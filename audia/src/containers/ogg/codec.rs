//! What Ogg has to know about the codecs inside of it.

use alloc::{vec, vec::Vec};

use crate::{
    codecs::{
        flac::{FrameHeader, StreamInfo, channel_layout},
        opus,
        speex::head as speex,
        vorbis::{
            Modes,
            headers::{self, Identification},
        },
    },
    media::{Codec, TimeBase, Track, TrackLabel},
    samples::{Channels, SampleFormat},
};

/// The codec of a logical stream while its headers are read.
#[derive(Debug)]
pub(super) enum Headers {
    Vorbis(Vec<Vec<u8>>),
    Flac {
        /// The block STREAMINFO with its header, empty until its packet comes.
        info: Vec<u8>,
        /// Blocks of metadata follow.
        has_more: bool,
        /// Written before the mapping was settled: a bare FLAC file cut into packets.
        is_old: bool,
    },
    Opus {
        head: Vec<u8>,
        has_tags: bool,
    },
    Speex {
        head: Vec<u8>,
        /// Headers that have to follow.
        missing: u32,
    },
}

/// How long the packets of a stream are.
#[derive(Debug, Clone)]
pub(crate) enum Timing {
    Vorbis {
        modes: Modes,
        /// Samples of the last block, `None` when the decoder starts anew.
        last: Option<u16>,
    },
    Flac {
        max_block: u16,
    },
    Opus {
        /// Samples at the start that are not to be played.
        skip: u16,
        streams: usize,
    },
    Speex {
        /// Samples of every packet.
        packet: u32,
    },
}

const VORBIS_HEADERS: usize = 3;
/// Place of the metadata block STREAMINFO, with its header, in the first packet of FLAC.
const FLAC_INFO: usize = 13;
/// The first packet of the old form, which has no fields of its own.
const OLD_FLAC: &[u8] = b"fLaC";
const FLAC_BLOCK_HEADER: usize = 4;
const FLAC_LAST_BLOCK: u8 = 0x80;

impl Headers {
    /// `None` when the packet does not start a stream of sound.
    pub(super) fn new(packet: &[u8]) -> Option<Self> {
        if packet.starts_with(b"\x01vorbis") {
            return Some(Self::Vorbis(vec![packet.to_vec()]));
        }
        if packet.starts_with(b"\x7fFLAC") {
            let info = packet.get(FLAC_INFO..).unwrap_or_default();
            return Some(Self::Flac {
                info: info.to_vec(),
                has_more: info.first().is_some_and(|flags| flags & FLAC_LAST_BLOCK == 0),
                is_old: false,
            });
        }
        if let Some(info) = packet.strip_prefix(OLD_FLAC) {
            return Some(Self::Flac {
                info: info.to_vec(),
                has_more: info.first().is_none_or(|flags| flags & FLAC_LAST_BLOCK == 0),
                is_old: true,
            });
        }
        if packet.starts_with(b"OpusHead") {
            return Some(Self::Opus {
                head: packet.to_vec(),
                has_tags: false,
            });
        }
        if packet.starts_with(speex::MAGIC) {
            return Some(Self::Speex {
                head: packet.to_vec(),
                missing: speex::headers_behind(packet),
            });
        }
        None
    }

    pub(super) const fn is_flac(&self) -> bool {
        matches!(self, Self::Flac { .. })
    }

    pub(super) const fn is_old_flac(&self) -> bool {
        matches!(self, Self::Flac { is_old: true, .. })
    }

    pub(super) fn are_complete(&self) -> bool {
        match self {
            Self::Vorbis(packets) => packets.len() == VORBIS_HEADERS,
            Self::Flac { has_more, .. } => !has_more,
            Self::Opus { has_tags, .. } => *has_tags,
            Self::Speex { missing, .. } => *missing == 0,
        }
    }

    pub(super) fn add(&mut self, packet: &[u8]) {
        match self {
            Self::Vorbis(packets) => packets.push(packet.to_vec()),
            Self::Flac { info, has_more, .. } => {
                if info.is_empty() {
                    *info = packet.to_vec();
                }
                // A frame means that the last block was not marked.
                let is_frame = packet.starts_with(&[u8::MAX]);
                *has_more = !is_frame && packet.first().is_some_and(|flags| flags & FLAC_LAST_BLOCK == 0);
            }
            Self::Opus { has_tags, .. } => *has_tags = true,
            Self::Speex { missing, .. } => *missing = missing.saturating_sub(1),
        }
    }

    /// Describes the stream once the headers are complete.
    pub(super) fn into_track(self) -> Result<(Track, Timing), &'static str> {
        match self {
            Self::Vorbis(packets) => {
                let [first, second, third] = &packets[..] else {
                    return Err("the headers of Vorbis are incomplete");
                };
                let info = Identification::parse(first)?;
                let codec_config = headers::join([first, second, third]);
                let modes = Modes::parse(&codec_config)?;
                let track = Track {
                    codec_config,
                    ..track(Codec::Vorbis, info.sample_rate, info.layout(), SampleFormat::F32)
                };
                Ok((track, Timing::Vorbis { modes, last: None }))
            }
            Self::Flac { info, .. } => {
                const NO_INFO: &str = "the description of the FLAC stream is broken";
                let info = info.get(FLAC_BLOCK_HEADER..).ok_or(NO_INFO)?;
                let info = info.get(..StreamInfo::BYTES).ok_or(NO_INFO)?;
                let info_fields = StreamInfo::parse(info, 0).map_err(|_| NO_INFO)?;
                let (format, max_block) = (info_fields.format, info_fields.max_block);
                let sample_format = SampleFormat::Int { bits: format.bits };
                let track = Track {
                    codec_config: info.to_vec(),
                    ..track(
                        Codec::Flac,
                        format.sample_rate,
                        channel_layout(format.channels),
                        sample_format,
                    )
                };
                Ok((track, Timing::Flac { max_block }))
            }
            Self::Opus { head: codec_config, .. } => {
                let head = opus::Head::parse(&codec_config)?;
                let track = Track {
                    codec_config,
                    ..track(Codec::Opus, opus::SAMPLE_RATE, head.layout(), SampleFormat::F32)
                };
                Ok((
                    track,
                    Timing::Opus {
                        skip: head.skip,
                        streams: head.streams,
                    },
                ))
            }
            Self::Speex { head: codec_config, .. } => {
                let head = speex::Head::parse(&codec_config)?;
                let track = Track {
                    codec_config,
                    ..track(
                        Codec::Speex,
                        head.sample_rate,
                        Channels::new(head.channels),
                        SampleFormat::F32,
                    )
                };
                let packet = head.packet_samples;
                Ok((track, Timing::Speex { packet }))
            }
        }
    }
}

fn track(codec: Codec, sample_rate: u32, channels: Channels, sample_format: SampleFormat) -> Track {
    Track {
        id: 0,
        codec,
        sample_rate,
        channels,
        sample_format,
        time_base: TimeBase::of_samples(sample_rate),
        samples: None,
        label: TrackLabel::NONE,
        coded_bytes: None,
        codec_config: Vec::new(),
    }
}

impl Timing {
    /// Samples that a packet gives, `None` when it does not tell.
    pub(crate) fn duration(&mut self, packet: &[u8]) -> Option<u32> {
        match self {
            Self::Vorbis { modes, last } => {
                let block = modes.block(packet)?;
                let before = last.replace(block);
                Some(before.map_or(0, |before| (u32::from(before) + u32::from(block)) / 4))
            }
            Self::Flac { .. } => FrameHeader::parse(packet).map(|header| u32::from(header.block_size)),
            Self::Opus { .. } => opus::duration(packet),
            Self::Speex { packet } => Some(*packet),
        }
    }

    /// Samples that no packet exceeds.
    pub(super) fn longest_packet(&self) -> i64 {
        match self {
            Self::Vorbis { modes, .. } => i64::from(modes.longest_block()),
            Self::Flac { max_block } => i64::from(*max_block),
            Self::Opus { .. } => i64::from(opus::LONGEST_PACKET),
            Self::Speex { packet } => i64::from(*packet),
        }
    }

    /// Samples behind the first position that belong to the preparation of the decoder.
    pub(super) fn skip(&self) -> i64 {
        match self {
            Self::Opus { skip, .. } => i64::from(*skip),
            _ => 0,
        }
    }

    /// Whether nearly all packets are equally long, and a cut at the end shortens only what is played of them.
    pub(super) const fn has_steady_packets(&self) -> bool {
        matches!(self, Self::Opus { .. } | Self::Speex { .. })
    }

    /// The next packet does not follow the last one.
    pub(crate) const fn reset(&mut self) {
        if let Self::Vorbis { last, .. } = self {
            *last = None;
        }
    }
}
