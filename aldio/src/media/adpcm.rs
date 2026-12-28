//! The kinds of ADPCM and the sizes of their blocks.

use super::Endian;

/// Codecs that store the difference of every sample to a predicted one in a few bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum AdpcmKind {
    /// Microsoft ADPCM. [`Track::codec_config`](super::Track::codec_config) is what follows the size of the extension in the format of a WAV file; when it is empty, the usual coefficients count.
    Microsoft,
    /// IMA ADPCM as in WAV files, with 4 bits for a sample.
    Ima,
    /// The same with 2, 3 or 5 bits, which hardly any program writes.
    ImaOf { bits: u8 },
    /// IMA ADPCM of QuickTime, called `ima4`.
    QuickTime,
    /// CRI ADX. [`Track::codec_config`](super::Track::codec_config) is the start of the file, at least the 18 bytes up to the frequency of the filter.
    Adx,
    /// ITU-T G.722 with 64 kbit/s. A packet is any number of bytes.
    G722,
    /// ITU-T G.726, which contains G.721 and parts of G.723, with 2 to 5 bits for a sample. The first one is in the highest bits of a byte in WAV ([`Endian::Big`]), in the lowest ones in AU ([`Endian::Little`]). A packet begins with a whole sample.
    G726 { bits: u8, endian: Endian },
    /// DFPWM 1a, one bit for a sample, the first one in the lowest bit of a byte. A packet is any number of bytes.
    Dfpwm,
    /// Yamaha ADPCM of 4 bits, the first sample in the lower half of a byte. A packet is any number of bytes.
    Yamaha,
    /// ADPCM of Creative with 4 bits, the first sample in the higher half of a byte. A packet is any number of bytes.
    Creative,
    /// ADPCM of Dialogic and OKI with 4 bits and samples of 12 bits, the first one in the higher half of a byte. A packet is any number of bytes.
    Dialogic,
    /// ADPCM of Flash with 2 to 5 bits, which every packet tells for itself.
    Flash,
}

impl AdpcmKind {
    /// Bytes that a channel takes in a block of QuickTime.
    pub(crate) const QUICKTIME_BLOCK_BYTES: u64 = 34;
    /// The same for ADX: a step and 32 samples.
    pub(crate) const ADX_BLOCK_BYTES: u64 = 18;
    /// The encoding of ADX in which every block chooses its filter.
    #[cfg(any(feature = "adx", feature = "adpcm"))]
    pub(crate) const ADX_WITH_FILTERS: u8 = 2;
    #[cfg(any(feature = "wav", feature = "adpcm"))]
    pub(crate) const MAX_G726_BITS: u8 = 5;
    #[cfg(any(feature = "wav", feature = "adpcm"))]
    pub(crate) const G726_BITS: core::ops::RangeInclusive<u8> = 2..=Self::MAX_G726_BITS;

    /// Of a sample, for [`Self::ImaOf`].
    #[cfg(any(feature = "wav", feature = "adpcm"))]
    pub(crate) const IMA_BITS: [u8; 3] = [2, 3, 5];

    /// In front of the sound of a packet of Flash.
    pub(crate) const FLASH_HEADER_BITS: u64 = 2;
    /// Of one channel, with those that the start of a block holds.
    pub(crate) const FLASH_BLOCK_SAMPLES: u64 = 4096;
    /// What programs write.
    const USUAL_FLASH_BITS: u8 = 4;

    /// Bits of a sample in a packet of Flash with this first byte.
    #[cfg(any(feature = "flv", feature = "adpcm", feature = "repair"))]
    pub(crate) const fn flash_code_bits(first: u8) -> u8 {
        (first >> 6) + 2
    }

    /// Samples of one channel in a packet of Flash. The bits that fill up its last byte may look like some more.
    pub(crate) const fn flash_samples(code_bits: u8, bytes: u64, channels: u16) -> u64 {
        /// A sample and the place of the step.
        const START_BITS: u64 = 16 + 6;
        let channels = if channels == 0 { 1 } else { channels as u64 };
        let (start, code) = (START_BITS * channels, code_bits as u64 * channels);
        let bits = bytes.saturating_mul(8).saturating_sub(Self::FLASH_HEADER_BITS);
        let block = start + code * (Self::FLASH_BLOCK_SAMPLES - 1);
        let rest = match (bits % block).checked_sub(start) {
            Some(bits) => 1 + bits / code,
            None => 0,
        };
        (bits / block).saturating_mul(Self::FLASH_BLOCK_SAMPLES) + rest
    }

    /// Whether the codec has no blocks, so that any bytes are sound.
    pub(crate) const fn is_stream(self) -> bool {
        matches!(
            self,
            Self::G722 | Self::G726 { .. } | Self::Dfpwm | Self::Yamaha | Self::Creative | Self::Dialogic
        )
    }

    /// Of every decoded sample.
    pub(crate) const fn sample_bits(self) -> u8 {
        if matches!(self, Self::Dfpwm) { 8 } else { 16 }
    }

    /// Samples of one channel in a block, which may be cut short.
    pub(crate) const fn samples_in(self, bytes: u64, channels: u16) -> u64 {
        const HEADER_BYTES: u64 = 7;
        const GROUP_BYTES: u64 = 4;
        let channels = if channels == 0 { 1 } else { channels as u64 };
        match self {
            Self::Microsoft => match bytes.checked_sub(HEADER_BYTES * channels) {
                Some(bytes) => 2 + bytes * 2 / channels,
                None => 0,
            },
            Self::Ima => match (bytes / (GROUP_BYTES * channels)).checked_sub(1) {
                Some(groups) => 1 + groups * GROUP_BYTES * 2,
                None => 0,
            },
            Self::ImaOf { bits } => {
                // Whole codes in whole words of 4 bytes.
                let (group_bytes, group_samples) = match bits {
                    0..=2 => (GROUP_BYTES, 16),
                    _ => (GROUP_BYTES * bits as u64, 32),
                };
                match bytes.checked_sub(GROUP_BYTES * channels) {
                    Some(bytes) => 1 + bytes / (group_bytes * channels) * group_samples,
                    None => 0,
                }
            }
            Self::QuickTime => bytes / (Self::QUICKTIME_BLOCK_BYTES * channels) * (Self::QUICKTIME_BLOCK_BYTES - 2) * 2,
            Self::Adx => bytes / (Self::ADX_BLOCK_BYTES * channels) * (Self::ADX_BLOCK_BYTES - 2) * 2,
            Self::G722 | Self::Yamaha | Self::Creative | Self::Dialogic => bytes.saturating_mul(2) / channels,
            Self::Flash => Self::flash_samples(Self::USUAL_FLASH_BITS, bytes, channels as u16),
            Self::Dfpwm => bytes.saturating_mul(8) / channels,
            Self::G726 { bits, .. } => {
                let bits = if bits == 0 { 1 } else { bits as u64 };
                bytes.saturating_mul(8) / bits / channels
            }
        }
    }
}
