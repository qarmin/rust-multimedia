//! Header of the frames of all layers (ISO/IEC 11172-3, 13818-3 and the unofficial MPEG 2.5).

use crate::samples::Channels;

const KILOBIT: u32 = 1000;
const FREE_FORMAT: u8 = 0;
const FORBIDDEN_RATE: u8 = 15;
/// In kbit/s for each index of a header, the first is the free format.
const RATES_1_LAYER_1: [u16; 15] = [0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448];
const RATES_1_LAYER_2: [u16; 15] = [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384];
const RATES_1_LAYER_3: [u16; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
const RATES_2_LAYER_1: [u16; 15] = [0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256];
const RATES_2_LAYERS_2_AND_3: [u16; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Version {
    Mpeg1,
    Mpeg2,
    Mpeg25,
}

impl Version {
    /// How often the sample rates of MPEG 1 are halved.
    const fn halvings(self) -> u32 {
        match self {
            Self::Mpeg1 => 0,
            Self::Mpeg2 => 1,
            Self::Mpeg25 => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Layer {
    I,
    II,
    #[expect(clippy::upper_case_acronyms, reason = "a number")]
    III,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChannelMode {
    Stereo,
    /// The two bits tell which of the methods are used, or from which band on.
    Joint(u8),
    Dual,
    Mono,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameHeader {
    pub(crate) version: Version,
    pub(crate) layer: Layer,
    pub(crate) has_crc: bool,
    rate_index: u8,
    /// Position of the sample rate among the three of its version.
    pub(super) frequency_index: u8,
    is_padded: bool,
    pub(crate) mode: ChannelMode,
}

impl FrameHeader {
    pub(crate) const BYTES: usize = 4;
    /// Of each channel in a part of layer III with its own description.
    #[cfg(feature = "cut")]
    pub(crate) const GRANULE_SAMPLES: u32 = 576;

    /// `None` when the four bytes are no header.
    pub(crate) fn parse(data: &[u8]) -> Option<Self> {
        let &[0xff, second, third, fourth] = data.first_chunk::<{ Self::BYTES }>()? else {
            return None;
        };
        let version = match second >> 3 {
            0b11111 => Version::Mpeg1,
            0b11110 => Version::Mpeg2,
            0b11100 => Version::Mpeg25,
            _ => return None,
        };
        let layer = match second >> 1 & 3 {
            0b11 => Layer::I,
            0b10 => Layer::II,
            0b01 => Layer::III,
            _ => return None,
        };
        let (rate_index, frequency_index) = (third >> 4, third >> 2 & 3);
        if rate_index == FORBIDDEN_RATE || frequency_index == 3 {
            return None;
        }
        Some(Self {
            version,
            layer,
            has_crc: second & 1 == 0,
            rate_index,
            frequency_index,
            is_padded: third & 2 != 0,
            mode: match fourth >> 6 {
                0 => ChannelMode::Stereo,
                1 => ChannelMode::Joint(fourth >> 4 & 3),
                2 => ChannelMode::Dual,
                _ => ChannelMode::Mono,
            },
        })
    }

    pub(crate) const fn sample_rate(self) -> u32 {
        let rate = match self.frequency_index {
            0 => 44_100,
            1 => 48_000,
            _ => 32_000,
        };
        rate >> self.version.halvings()
    }

    pub(crate) const fn channel_count(self) -> usize {
        match self.mode {
            ChannelMode::Mono => 1,
            _ => 2,
        }
    }

    pub(crate) const fn channels(self) -> Channels {
        Channels::new(self.channel_count() as u16)
    }

    pub(crate) const fn is_free_format(self) -> bool {
        self.rate_index == FREE_FORMAT
    }

    /// Bits per second, 0 for the free format.
    pub(crate) fn bit_rate(self) -> u32 {
        let rates = match (self.version, self.layer) {
            (Version::Mpeg1, Layer::I) => &RATES_1_LAYER_1,
            (Version::Mpeg1, Layer::II) => &RATES_1_LAYER_2,
            (Version::Mpeg1, Layer::III) => &RATES_1_LAYER_3,
            (_, Layer::I) => &RATES_2_LAYER_1,
            (_, Layer::II | Layer::III) => &RATES_2_LAYERS_2_AND_3,
        };
        rates
            .get(usize::from(self.rate_index))
            .map_or(0, |&rate| u32::from(rate) * KILOBIT)
    }

    /// Samples of each channel.
    pub(crate) const fn samples(self) -> u32 {
        match (self.layer, self.version) {
            (Layer::I, _) => 384,
            (Layer::III, Version::Mpeg2 | Version::Mpeg25) => 576,
            (Layer::II, _) | (Layer::III, Version::Mpeg1) => 1152,
        }
    }

    /// Bytes that padding adds.
    pub(crate) const fn padding(self) -> usize {
        match (self.is_padded, self.layer) {
            (false, _) => 0,
            (true, Layer::I) => 4,
            (true, _) => 1,
        }
    }

    /// Length of the whole frame. The free format does not tell it; `free_bytes` is that of a frame without padding.
    pub(crate) fn frame_bytes(self, free_bytes: Option<usize>) -> Option<usize> {
        if self.is_free_format() {
            return free_bytes.map(|bytes| bytes + self.padding());
        }
        let bytes = (self.samples() / 8 * self.bit_rate() / self.sample_rate()) as usize;
        let slot = if self.layer == Layer::I { 4 } else { 1 };
        Some(bytes / slot * slot + self.padding())
    }

    /// Bytes behind the header and its checksum that describe the sound of layer III.
    pub(crate) const fn side_info_bytes(self) -> usize {
        match (self.version, self.mode) {
            (Version::Mpeg1, ChannelMode::Mono) => 17,
            (Version::Mpeg1, _) => 32,
            (_, ChannelMode::Mono) => 9,
            (_, _) => 17,
        }
    }

    /// Whether both can be frames of the same stream. Bit rate and channel mode may change.
    pub(crate) fn is_same_stream(self, other: Self) -> bool {
        self.version == other.version
            && self.layer == other.layer
            && self.frequency_index == other.frequency_index
            && self.is_free_format() == other.is_free_format()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_usual_header() {
        let header = FrameHeader::parse(&[0xff, 0xfb, 0x92, 0x64]).unwrap();
        assert_eq!((header.version, header.layer), (Version::Mpeg1, Layer::III));
        assert_eq!(header.mode, ChannelMode::Joint(2));
        assert_eq!((header.sample_rate(), header.bit_rate()), (44_100, 128_000));
        assert_eq!(header.frame_bytes(None), Some(418));
        assert!(!header.has_crc);
    }

    #[test]
    fn lengths_of_other_layers_and_versions() {
        let bytes = |header: [u8; 4]| FrameHeader::parse(&header).unwrap().frame_bytes(Some(700));
        // 384 samples at 32 kHz with 448 kbit/s, and with padding
        assert_eq!(bytes([0xff, 0xff, 0xe8, 0]), Some(672));
        assert_eq!(bytes([0xff, 0xff, 0xea, 0]), Some(676));
        // layer II at 48 kHz with 192 kbit/s
        assert_eq!(bytes([0xff, 0xfd, 0xa4, 0]), Some(576));
        // layer III at 8 kHz with 8 kbit/s
        assert_eq!(bytes([0xff, 0xe3, 0x18, 0xc0]), Some(72));
        assert_eq!(bytes([0xff, 0xfb, 0x02, 0]), Some(701));
    }

    #[test]
    fn other_sync_words_are_refused() {
        for header in [
            [0xff, 0xf8, 0xc9, 0x18],
            [0xff, 0xf1, 0x50, 0x80],
            [0xff, 0xfb, 0xf0, 0],
            [0xff, 0xfb, 0x9c, 0],
            [0xff, 0xeb, 0x90, 0],
        ] {
            assert_eq!(FrameHeader::parse(&header), None);
        }
        assert_eq!(FrameHeader::parse(&[0xff, 0xfb, 0x90]), None);
    }
}
