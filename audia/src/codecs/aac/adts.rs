//! The header that makes frames of AAC a stream of their own, ADTS of ISO/IEC 13818-7.

use super::bands::{ObjectType, RATES};
use crate::samples::Channels;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AdtsHeader(u64);

impl AdtsHeader {
    pub(crate) const BYTES: usize = 7;
    /// Samples of one channel in each block of a frame.
    pub(crate) const BLOCK_SAMPLES: u32 = 1024;
    const CHECKSUM_BYTES: usize = 2;
    const BITS: u32 = Self::BYTES as u32 * 8;
    /// The fields that stay the same in a stream: everything up to the layout of the channels, without the bits for private use and for the checksum.
    const STREAM_MASK: u64 = 0x00ff_fefd_c000_0000;

    pub(crate) fn parse(data: &[u8]) -> Option<Self> {
        let bytes: &[u8; Self::BYTES] = data.first_chunk()?;
        let header = Self(bytes.iter().fold(0, |value, &byte| value << 8 | u64::from(byte)));
        let is_valid = header.field(0, 12) == 0xfff
            && header.field(13, 2) == 0
            && RATES.get(header.rate_index()).is_some()
            && header.frame_bytes() > header.bytes();
        is_valid.then_some(header)
    }

    /// Bits counted from the start of the header.
    const fn field(self, start: u32, count: u32) -> u32 {
        (self.0 >> (Self::BITS - start - count)) as u32 & ((1 << count) - 1)
    }

    const fn rate_index(self) -> usize {
        self.field(18, 4) as usize
    }

    pub(crate) const fn has_crc(self) -> bool {
        self.field(15, 1) == 0
    }

    /// `None` for the types that cannot be decoded.
    pub(super) const fn object_type(self) -> Option<ObjectType> {
        match self.field(16, 2) {
            0 => Some(ObjectType::Main),
            1 => Some(ObjectType::LowComplexity),
            _ => None,
        }
    }

    pub(crate) fn sample_rate(self) -> u32 {
        RATES.get(self.rate_index()).copied().unwrap_or(1)
    }

    pub(super) const fn channel_configuration(self) -> u32 {
        self.field(23, 3)
    }

    /// As far as the header alone tells.
    pub(crate) fn channels(self) -> Channels {
        let channels = super::AacConfig::of_adts(self).map(|config| config.channels());
        channels
            .ok()
            .filter(|channels| channels.count() > 0)
            .unwrap_or(Channels::STEREO)
    }

    /// Length of the header with its checksum.
    pub(crate) const fn bytes(self) -> usize {
        if self.has_crc() {
            Self::BYTES + Self::CHECKSUM_BYTES
        } else {
            Self::BYTES
        }
    }

    pub(crate) const fn frame_bytes(self) -> usize {
        self.field(30, 13) as usize
    }

    pub(crate) fn to_bytes(self) -> [u8; Self::BYTES] {
        let [_, bytes @ ..] = self.0.to_be_bytes();
        bytes
    }

    /// The header of another frame with one block and no checksum.
    #[cfg(feature = "repair")]
    pub(super) fn with_body(self, bytes: usize) -> [u8; Self::BYTES] {
        const NO_CHECKSUM: u64 = 1 << 40;
        /// The length, how full the buffer is, and the number of blocks.
        const FIELDS_OF_FRAME: u64 = (1 << 26) - 1;
        /// Says that the bit rate varies.
        const ANY_FULLNESS: u64 = 0x7ff << 2;
        let len = (bytes + Self::BYTES) as u64;
        Self(self.0 & !FIELDS_OF_FRAME | NO_CHECKSUM | len << 13 | ANY_FULLNESS).to_bytes()
    }

    pub(super) const fn blocks(self) -> u32 {
        self.field(54, 2) + 1
    }

    pub(crate) const fn samples(self) -> u32 {
        self.blocks() * Self::BLOCK_SAMPLES
    }

    pub(crate) const fn is_same_stream(self, other: Self) -> bool {
        (self.0 ^ other.0) & Self::STREAM_MASK == 0
    }
}
