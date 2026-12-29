//! How containers describe their sound, each in its own way.

use super::sound::SoundCodec;
use crate::{
    codecs::sound::vorbis::Blocks,
    media::{Track, TrackKind},
};

/// What the container of a track says about its codec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SoundSettings {
    /// A `WAVEFORMATEX`.
    Wave(Vec<u8>),
    /// Settings that begin with the name of the codec: an `OpusHead`, or metadata of FLAC from `fLaC` on.
    Named {
        bytes: Vec<u8>,
        /// Samples at the start that count in the times, but are not shown.
        lead: u32,
    },
    Codec(SoundCodec),
    /// Vorbis whose packets have no times of their own: its headers in the layout of Matroska, and the sizes of its
    /// blocks.
    Vorbis(Vec<u8>, Blocks),
}

/// Samples that are not coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pcm {
    /// Of one channel, always whole bytes.
    pub(in crate::containers) bits: u16,
    pub(in crate::containers) is_big_endian: bool,
    pub(in crate::containers) value: PcmValue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::containers) enum PcmValue {
    Signed,
    Unsigned,
    Float,
}

impl Pcm {
    const BYTE: u16 = 8;

    /// `None` for depths that nobody uses, or that are not whole bytes.
    pub(in crate::containers) const fn new(bits: u16, is_big_endian: bool, value: PcmValue) -> Option<Self> {
        let is_known = match value {
            PcmValue::Float => matches!(bits, 32 | 64),
            PcmValue::Signed => matches!(bits, 8 | 16 | 24 | 32),
            PcmValue::Unsigned => bits == Self::BYTE,
        };
        if !is_known {
            return None;
        }
        Some(Self {
            bits,
            is_big_endian,
            value,
        })
    }

    /// Bytes of one sample of all channels.
    pub(in crate::containers) const fn block(self, channels: u16) -> usize {
        (self.bits / Self::BYTE) as usize * channels as usize
    }

    /// In the byte order of Intel, where samples of eight bits have no sign.
    const fn of_wave(bits: u16, is_float: bool) -> Option<Self> {
        let value = match (is_float, bits) {
            (true, _) => PcmValue::Float,
            (false, Self::BYTE) => PcmValue::Unsigned,
            (false, _) => PcmValue::Signed,
        };
        Self::new(bits, false, value)
    }
}

/// Sound of telephones, a byte for every sample of a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::containers) enum Law {
    A,
    Mu,
}

impl Law {
    const fn tag(self) -> u16 {
        match self {
            Self::A => 6,
            Self::Mu => 7,
        }
    }

    pub(in crate::containers) fn settings(self, track: &Track) -> Option<SoundSettings> {
        const BITS: u16 = 8;
        const NOTHING_BEHIND: u16 = 0;
        let TrackKind::Audio {
            sample_rate, channels, ..
        } = track.kind
        else {
            return None;
        };
        let bytes_in_second = sample_rate.checked_mul(channels.into()).filter(|&bytes| bytes > 0)?;
        let mut format = Vec::new();
        format.extend([self.tag(), channels].map(u16::to_le_bytes).as_flattened());
        format.extend([sample_rate, bytes_in_second].map(u32::to_le_bytes).as_flattened());
        format.extend([channels, BITS, NOTHING_BEHIND].map(u16::to_le_bytes).as_flattened());
        Some(SoundSettings::Wave(format))
    }
}

/// The parts of a `WAVEFORMATEX` that matter here.
pub(super) struct Wave<'w> {
    pub(super) tag: u16,
    pub(super) channels: u16,
    pub(super) rate: u32,
    pub(super) extra: &'w [u8],
    /// Bytes of one sample of all channels.
    block: u16,
}

impl<'w> Wave<'w> {
    const SIZE: usize = 16;
    const TAG_PCM: u16 = 1;
    const TAG_FLOAT: u16 = 3;

    pub(super) fn parse(bytes: &'w [u8]) -> Option<Self> {
        const EXTENSIBLE: u16 = 0xFFFE;
        const SUBFORMAT_AT: usize = 24;
        const BLOCK_AT: usize = 12;
        /// Bytes of the longer form in front of what a codec adds.
        const EXTENSIBLE_SIZE: usize = 40;
        let short = |at: usize| Some(u16::from_le_bytes(*bytes.get(at..)?.first_chunk()?));
        let (tag, extra_at) = match short(0)? {
            EXTENSIBLE => (short(SUBFORMAT_AT)?, EXTENSIBLE_SIZE),
            tag => (tag, Self::SIZE + 2),
        };
        Some(Self {
            tag,
            channels: short(2)?,
            rate: u32::from_le_bytes(*bytes.get(4..)?.first_chunk()?),
            extra: bytes.get(extra_at..).unwrap_or_default(),
            block: short(BLOCK_AT)?,
        })
    }

    /// Bytes of one sample of all channels when a packet can be cut behind each of them.
    pub(super) fn telephone_block(&self) -> Option<usize> {
        let is_known = [Law::A, Law::Mu].map(Law::tag).contains(&self.tag);
        (is_known && self.channels > 0).then_some(self.channels.into())
    }

    /// Sound that this format describes completely, so that others can do it too.
    pub(super) fn plain_codec(&self) -> Option<SoundCodec> {
        const BITS: u16 = 8;
        const TAG_DTS: u16 = 0x2001;
        match self.tag {
            Self::TAG_PCM | Self::TAG_FLOAT => {
                let bits = self.block.checked_div(self.channels)?.checked_mul(BITS)?;
                let is_whole = self.block.is_multiple_of(self.channels);
                let pcm = Pcm::of_wave(bits, self.tag == Self::TAG_FLOAT).filter(|_| is_whole)?;
                Some(SoundCodec::Pcm(pcm))
            }
            TAG_DTS => Some(SoundCodec::Dts),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wave_format_tells_uncompressed_sound() {
        let format = |tag: u8, channels: u8, block: u8| {
            let mut bytes = vec![tag, 0, channels, 0, 0x80, 0xBB, 0, 0, 0, 0, 0, 0, block, 0, 16, 0];
            bytes.extend([0, 0]);
            bytes
        };
        let codec = |bytes: &[u8]| Wave::parse(bytes).unwrap().plain_codec();
        let pcm = |bits, value| Some(SoundCodec::Pcm(Pcm::new(bits, false, value).unwrap()));
        assert_eq!(codec(&format(1, 2, 4)), pcm(16, PcmValue::Signed));
        assert_eq!(codec(&format(1, 2, 2)), pcm(8, PcmValue::Unsigned));
        assert_eq!(codec(&format(1, 1, 3)), pcm(24, PcmValue::Signed));
        assert_eq!(codec(&format(3, 2, 8)), pcm(32, PcmValue::Float));
        assert_eq!(codec(&format(1, 2, 5)), None);
        assert_eq!(codec(&format(1, 0, 4)), None);
    }

    #[test]
    fn telephones_have_a_byte_for_each_sample() {
        let track = |sample_rate, channels| Track {
            id: 1,
            kind: TrackKind::Audio {
                codec: crate::media::AudioCodec::Other,
                sample_rate,
                channels,
            },
            time_base: crate::media::TimeBase::new(1, 1000),
            duration: None,
            packet_count: None,
            byte_count: None,
            nominal_frame_rate: None,
            codec_config: Vec::new(),
        };
        let expected = [7, 0, 2, 0, 0x40, 0x1F, 0, 0, 0x80, 0x3E, 0, 0, 2, 0, 8, 0, 0, 0];
        assert_eq!(
            Law::Mu.settings(&track(8000, 2)),
            Some(SoundSettings::Wave(expected.to_vec()))
        );
        assert_eq!(Wave::parse(&expected).unwrap().telephone_block(), Some(2));
        assert_eq!(Law::A.settings(&track(0, 1)), None);
    }

    #[test]
    fn a_codec_adds_its_settings_behind_either_form() {
        const TAG_AAC: u8 = 0xFF;
        const SETTINGS: [u8; 2] = [0x12, 0x30];
        let mut plain = [0; 18].to_vec();
        plain[0] = TAG_AAC;
        plain.extend(SETTINGS);
        let mut extensible = [0; 40].to_vec();
        extensible[..2].fill(0xFF);
        extensible[0] = 0xFE;
        extensible[24] = TAG_AAC;
        extensible.extend(SETTINGS);
        for bytes in [plain, extensible] {
            let wave = Wave::parse(&bytes).unwrap();
            assert_eq!((wave.tag, wave.extra), (TAG_AAC.into(), &SETTINGS[..]));
        }
    }
}
