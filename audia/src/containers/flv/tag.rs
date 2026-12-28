//! The header of a tag and what the first byte of its sound tells.

use alloc::vec::Vec;

use super::{
    Role,
    extended::{EXTENDED_HEADER_BYTES, NewCodec, role_of},
};
use crate::{
    media::{AdpcmKind, Codec, CodecId, Endian, PcmEncoding, PcmLayout, TimeBase, Track, TrackLabel},
    samples::{Channels, SampleFormat},
};

/// Of the file.
pub(super) const HEADER_BYTES: usize = 9;
pub(super) const TAG_HEADER_BYTES: usize = 11;
/// Behind every tag and the header.
pub(super) const SIZE_BYTES: usize = 4;
/// The format of the sound, and for AAC the kind of the packet.
pub(super) const SOUND_HEADER_BYTES: usize = 2;
pub(super) const FILE_SIGNATURE: &[u8] = b"FLV\x01";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Sound,
    Picture,
    Notes,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Tag {
    pub(super) kind: Kind,
    pub(super) is_encrypted: bool,
    /// Behind the header.
    pub(super) bytes: u32,
    pub(super) time: i32,
}

impl Tag {
    pub(super) fn parse(data: &[u8]) -> Option<Self> {
        const ENCRYPTED: u8 = 0x20;
        let &[kind, s2, s1, s0, t2, t1, t0, t3, 0, 0, 0] = data.first_chunk::<TAG_HEADER_BYTES>()? else {
            return None;
        };
        Some(Self {
            kind: match kind & !ENCRYPTED {
                8 => Kind::Sound,
                9 => Kind::Picture,
                18 => Kind::Notes,
                _ => return None,
            },
            is_encrypted: kind & ENCRYPTED != 0,
            bytes: u32::from_be_bytes([0, s2, s1, s0]),
            time: i32::from_be_bytes([t3, t2, t1, t0]),
        })
    }

    /// With its header.
    pub(super) const fn len(self) -> u64 {
        TAG_HEADER_BYTES as u64 + self.bytes as u64
    }
}

/// What the first byte of the sound tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sound {
    /// The byte that tells everything else.
    pub(super) byte: u8,
    pub(super) format: u8,
    sample_rate: u32,
    has_wide_samples: bool,
    is_stereo: bool,
    /// Of the newer form.
    pub(super) new_codec: Option<NewCodec>,
}

impl Sound {
    pub(super) const MP3: u8 = 2;
    const NELLY_16K: u8 = 4;
    const NELLY_8K: u8 = 5;
    const NELLY: u8 = 6;
    pub(super) const AAC: u8 = 10;
    const SPEEX: u8 = 11;
    pub(super) const SLOW_MP3: u8 = 14;
    /// The newer form, whose second half of the byte is the kind of the packet.
    const EXTENDED: u8 = 9;

    /// What the start of a tag says about the sound and itself. `None` for forms that are not known.
    pub(super) fn read(start: &[u8]) -> Option<(Self, Role)> {
        let (&first, rest) = start.split_first()?;
        let sound = Self::new(first);
        if sound.format == Self::EXTENDED {
            let role = role_of(first)?;
            return Some((Self::of_new_form(NewCodec::of(*rest.first_chunk()?)), role));
        }
        let is_config = sound.format == Self::AAC && rest.first() == Some(&0);
        Some((sound, if is_config { Role::Config } else { Role::Packet }))
    }

    pub(super) const fn is_new_form(first: u8) -> bool {
        first >> 4 == Self::EXTENDED
    }

    pub(super) const fn of_new_form(codec: NewCodec) -> Self {
        const IS_PACKET: u8 = 1;
        let mut sound = Self::new(Self::EXTENDED << 4 | IS_PACKET);
        sound.new_codec = Some(codec);
        sound
    }

    /// What a new tag has in front of a packet, or of a description.
    #[cfg(feature = "repair")]
    pub(super) fn header(self, is_packet: bool) -> Vec<u8> {
        let kind = u8::from(is_packet);
        match self.new_codec {
            Some(codec) => [&[Self::EXTENDED << 4 | kind][..], &codec.name()].concat(),
            None if self.format == Self::AAC => [self.byte, kind].to_vec(),
            None => [self.byte].to_vec(),
        }
    }

    /// Of the codecs that both forms have, `None` for others of the older one.
    pub(super) const fn codec(self) -> Option<NewCodec> {
        match (self.new_codec, self.format) {
            (Some(codec), _) => Some(codec),
            (None, Self::AAC) => Some(NewCodec::Aac),
            (None, Self::MP3 | Self::SLOW_MP3) => Some(NewCodec::Mp3),
            (None, _) => None,
        }
    }

    pub(super) fn is_same_codec(self, other: Self) -> bool {
        self.format == other.format && self.new_codec == other.new_codec
    }

    /// Whether a description only differs from an earlier one in what an encoder knows at its end: the lengths and the MD5 of FLAC.
    pub(super) fn is_completed_by(self, old: &[u8], new: &[u8]) -> bool {
        let Some(codec @ NewCodec::Flac) = self.new_codec else {
            return false;
        };
        codec
            .format_of_flac(old)
            .is_some_and(|old| codec.format_of_flac(new) == Some(old))
    }

    #[cfg(feature = "aac")]
    pub(super) fn is_aac(self) -> bool {
        self.format == Self::AAC || self.new_codec == Some(NewCodec::Aac)
    }

    pub(super) const fn new(byte: u8) -> Self {
        Self {
            byte,
            format: byte >> 4,
            sample_rate: match byte >> 2 & 3 {
                0 => 5512,
                1 => 11_025,
                2 => 22_050,
                _ => 44_100,
            },
            has_wide_samples: byte & 2 != 0,
            is_stereo: byte & 1 != 0,
            new_codec: None,
        }
    }

    /// Bytes in front of the packet.
    pub(super) const fn header_bytes(self) -> usize {
        match self.format {
            Self::AAC => SOUND_HEADER_BYTES,
            Self::EXTENDED => EXTENDED_HEADER_BYTES,
            _ => 1,
        }
    }

    fn new_track(codec: NewCodec, config: Vec<u8>, start: &[u8]) -> Track {
        let config = codec.config(config);
        let (sample_rate, channels, sample_format) = codec.describe(&config, start);
        Track {
            id: 0,
            codec: codec.codec(),
            sample_rate,
            channels,
            sample_format,
            time_base: TimeBase::of_samples(sample_rate),
            samples: None,
            label: TrackLabel::NONE,
            coded_bytes: None,
            codec_config: config,
        }
    }

    /// `config` is the description that some codecs have, `start` is that of the first packet.
    pub(super) fn track(self, config: Vec<u8>, start: &[u8]) -> Track {
        if let Some(codec) = self.new_codec {
            return Self::new_track(codec, config, start);
        }
        const TELEPHONE_RATE: u32 = 8000;
        const WIDE_TELEPHONE_RATE: u32 = 16_000;
        let pcm = |encoding, bytes: u8| {
            Codec::Pcm(PcmLayout {
                encoding,
                endian: Endian::Little,
                bytes,
                bits: bytes * 8,
            })
        };
        let named = |name| Codec::Other(CodecId::Named(name));
        let mut sample_rate = self.sample_rate;
        let mut channels = Channels::new(if self.is_stereo { 2 } else { 1 });
        let codec = match self.format {
            0 | 3 if self.has_wide_samples => pcm(PcmEncoding::Signed, 2),
            0 | 3 => pcm(PcmEncoding::Unsigned, 1),
            1 => Codec::Adpcm(AdpcmKind::Flash),
            Self::MP3 | Self::SLOW_MP3 => Codec::Mp3,
            Self::NELLY_16K | Self::NELLY_8K | Self::NELLY => Codec::Nellymoser,
            7 => pcm(PcmEncoding::ALaw, 1),
            8 => pcm(PcmEncoding::MuLaw, 1),
            Self::AAC => Codec::Aac,
            Self::SPEEX => Codec::Speex,
            _ => named("unknown"),
        };
        match self.format {
            Self::NELLY_16K | Self::SPEEX => sample_rate = WIDE_TELEPHONE_RATE,
            Self::NELLY_8K | 7 | 8 | Self::SLOW_MP3 => sample_rate = TELEPHONE_RATE,
            Self::AAC => {
                if let Some(known) = describe_aac(&config) {
                    (sample_rate, channels) = known;
                }
            }
            _ => {}
        }
        if codec == Codec::Mp3
            && let Some(known) = describe_mpeg(start)
        {
            (sample_rate, channels) = known;
        }
        if matches!(codec, Codec::Nellymoser | Codec::Speex) {
            channels = Channels::new(1);
        }
        let sample_format = match codec {
            Codec::Pcm(layout) => layout.sample_format(),
            Codec::Other(_) | Codec::Adpcm(_) => SampleFormat::I16,
            _ => SampleFormat::F32,
        };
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
            codec_config: config,
        }
    }
}

#[cfg(feature = "aac")]
pub(super) fn describe_aac(config: &[u8]) -> Option<(u32, Channels)> {
    let config = crate::codecs::aac::AacConfig::parse(config).ok()?;
    Some((config.sample_rate, config.channels()))
}

#[cfg(not(feature = "aac"))]
pub(super) const fn describe_aac(_config: &[u8]) -> Option<(u32, Channels)> {
    None
}

#[cfg(feature = "mp3")]
pub(super) fn describe_mpeg(start: &[u8]) -> Option<(u32, Channels)> {
    let header = crate::codecs::mpeg::header::FrameHeader::parse(start)?;
    Some((header.sample_rate(), header.channels()))
}

#[cfg(not(feature = "mp3"))]
pub(super) const fn describe_mpeg(_start: &[u8]) -> Option<(u32, Channels)> {
    None
}

#[cfg(feature = "mp3")]
pub(super) fn mpeg_samples(start: &[u8]) -> u64 {
    crate::codecs::mpeg::header::FrameHeader::parse(start).map_or(0, |header| header.samples().into())
}

#[cfg(not(feature = "mp3"))]
pub(super) const fn mpeg_samples(_start: &[u8]) -> u64 {
    0
}

pub(in crate::containers) fn is_start(start: &[u8]) -> bool {
    start.starts_with(FILE_SIGNATURE) && start.get(5..HEADER_BYTES) == Some(&(HEADER_BYTES as u32).to_be_bytes())
}
