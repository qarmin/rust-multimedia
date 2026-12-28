//! Headers of blocks and the parts inside of them.

use alloc::vec::Vec;

use super::Fault;
use crate::{bytes::ByteReader, media::Endian, samples::SampleFormat};

pub(crate) const MAGIC: [u8; 4] = *b"wvpk";
const UNCOUNTED_BYTES: u32 = Block::UNCOUNTED_BYTES;
const MAX_BLOCK_BYTES: u32 = 1 << 20;
const RATES: [u32; 15] = [
    6000, 8000, 9600, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000, 64000, 88200, 96000, 192_000,
];

pub(crate) mod flag {
    pub(super) const BYTES: u32 = 3;
    pub(super) const MONO: u32 = 1 << 2;
    pub(crate) const HYBRID: u32 = 1 << 3;
    pub(crate) const JOINED: u32 = 1 << 4;
    pub(super) const FLOAT: u32 = 1 << 7;
    pub(crate) const HAS_LOW_BITS: u32 = 1 << 8;
    pub(crate) const FOLLOWS_LEVEL: u32 = 1 << 9;
    pub(crate) const BALANCES: u32 = 1 << 10;
    pub(crate) const FIRST: u32 = 1 << 11;
    pub(crate) const LAST: u32 = 1 << 12;
    pub(super) const SHIFT_AT: u32 = 13;
    pub(super) const RATE_AT: u32 = 23;
    pub(crate) const HAS_CHECKSUM: u32 = 1 << 28;
    pub(super) const TWO_EQUAL: u32 = 1 << 30;
    pub(crate) const DSD: u32 = 1 << 31;
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Block {
    pub(crate) bytes: u32,
    pub(super) version: u16,
    /// `None` when the file does not tell it.
    pub(crate) total: Option<u64>,
    pub(crate) index: u64,
    pub(crate) samples: u32,
    pub(super) flags: u32,
    /// Of the samples before their low bits are added.
    pub(super) checksum: u32,
}

impl Block {
    pub(crate) const HEADER_BYTES: usize = 32;
    pub(super) const MAX_SAMPLES: u32 = 1 << 17;
    pub(super) const VERSIONS: core::ops::RangeInclusive<u16> = 0x402..=0x410;
    /// The size of a block does not count these.
    pub(super) const UNCOUNTED_BYTES: u32 = 8;

    pub(crate) fn parse(data: &[u8]) -> Option<Self> {
        let mut reader = ByteReader::new(data, 0, Endian::Little, "a block");
        if reader.array().ok()? != MAGIC {
            return None;
        }
        let bytes = reader.u32().ok()?.checked_add(UNCOUNTED_BYTES)?;
        let version = reader.u16().ok()?;
        let [index_high, total_high] = reader.array().ok()?.map(u64::from);
        let total_low = reader.u32().ok()?;
        let index = u64::from(reader.u32().ok()?) | index_high << 32;
        let (samples, flags, checksum) = (reader.u32().ok()?, reader.u32().ok()?, reader.u32().ok()?);
        let is_possible = Self::VERSIONS.contains(&version)
            && (Self::HEADER_BYTES as u32..=MAX_BLOCK_BYTES + UNCOUNTED_BYTES).contains(&bytes)
            && samples <= Self::MAX_SAMPLES;
        is_possible.then_some(Self {
            bytes,
            version,
            // Lengths whose lower half would mean "unknown" are left out in the count.
            total: (total_low != u32::MAX).then(|| (u64::from(total_low) | total_high << 32) - total_high),
            index,
            samples,
            flags,
            checksum,
        })
    }

    pub(crate) const fn has(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }

    /// Channels of the output.
    pub(crate) const fn channels(&self) -> u16 {
        if self.has(flag::MONO) { 1 } else { 2 }
    }

    /// Whether only one channel is coded, which may be played as two.
    pub(super) const fn is_coded_as_one(&self) -> bool {
        self.has(flag::MONO | flag::TWO_EQUAL)
    }

    #[cfg(feature = "repair")]
    pub(super) const fn coded_channels(&self) -> u16 {
        if self.is_coded_as_one() { 1 } else { 2 }
    }

    /// Without everything that says how samples are coded.
    #[cfg(feature = "repair")]
    pub(super) const fn flags_of_silence(&self) -> u32 {
        self.flags
            & !(flag::HYBRID
                | flag::JOINED
                | flag::HAS_LOW_BITS
                | flag::FOLLOWS_LEVEL
                | flag::BALANCES
                | flag::HAS_CHECKSUM)
    }

    pub(super) const fn is_float(&self) -> bool {
        self.has(flag::FLOAT)
    }

    /// Bits of a stored sample, of which the lowest [`Self::shift`] are zeros.
    pub(super) const fn width(&self) -> u32 {
        ((self.flags & flag::BYTES) + 1) * 8
    }

    pub(super) const fn shift(&self) -> u32 {
        (self.flags >> flag::SHIFT_AT) & 31
    }

    pub(crate) fn sample_format(&self) -> SampleFormat {
        if self.is_float() {
            return SampleFormat::F32;
        }
        SampleFormat::Int {
            bits: self.width().saturating_sub(self.shift()).max(1) as u8,
        }
    }

    pub(crate) fn sample_rate(&self) -> Option<u32> {
        RATES.get((self.flags >> flag::RATE_AT) as usize & 15).copied()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PartKind {
    Terms,
    Weights,
    History,
    Levels,
    Hybrid,
    Float,
    Integer,
    Sound,
    /// What a file of its own adds to the sound of a hybrid one.
    Correction,
    /// Low bits of integers and of floating point.
    LowBits,
    /// The same with limits in front that make it shorter.
    LimitedLowBits,
    Channels,
    SampleRate,
    Checksum,
    /// What stood in front of the sound and behind it in the original file.
    OriginalFile,
    /// The MD5 of the sound of the original file.
    Hash,
    /// Something that is not needed for the sound.
    Other,
    /// Something that the sound cannot be understood without.
    Unknown,
}

impl PartKind {
    const NAME: u8 = 0x3f;
    const IS_OPTIONAL: u8 = 0x20;

    pub(super) const fn from_byte(byte: u8) -> Self {
        match byte & Self::NAME {
            0x02 => Self::Terms,
            0x03 => Self::Weights,
            0x04 => Self::History,
            0x05 => Self::Levels,
            0x06 => Self::Hybrid,
            0x08 => Self::Float,
            0x09 => Self::Integer,
            0x0a => Self::Sound,
            0x0b => Self::Correction,
            0x0c => Self::LowBits,
            0x0d => Self::Channels,
            0x21..=0x24 => Self::OriginalFile,
            0x26 | 0x29 => Self::Hash,
            0x27 => Self::SampleRate,
            0x2c => Self::LimitedLowBits,
            0x2f => Self::Checksum,
            // Padding, the program that made the file, and the shape of the noise, which only a correction needs.
            0x00 | 0x01 | 0x07 => Self::Other,
            name if name & Self::IS_OPTIONAL != 0 => Self::Other,
            _ => Self::Unknown,
        }
    }

    /// The name of a part that a repair writes or looks for.
    #[cfg(feature = "repair")]
    pub(super) const fn to_byte(self) -> u8 {
        match self {
            Self::Terms => 0x02,
            Self::Weights => 0x03,
            Self::History => 0x04,
            Self::Levels => 0x05,
            Self::Float => 0x08,
            Self::Sound => 0x0a,
            Self::Channels => 0x0d,
            Self::SampleRate => 0x27,
            Self::Checksum => 0x2f,
            _ => 0x00,
        }
    }
}

/// Walks over the parts of a block, given all of it.
pub(crate) struct Parts<'a> {
    reader: ByteReader<'a>,
}

impl<'a> Parts<'a> {
    const IS_ODD: u8 = 0x40;
    pub(super) const IS_LONG: u8 = 0x80;
    #[cfg(feature = "repair")]
    pub(super) const SHORT_HEADER_BYTES: usize = 2;

    pub(crate) fn new(block: &'a [u8]) -> Self {
        let body = block.get(Block::HEADER_BYTES..).unwrap_or_default();
        Self {
            reader: ByteReader::new(body, Block::HEADER_BYTES as u64, Endian::Little, "a part of a block"),
        }
    }

    /// Offset of the next part in the block.
    pub(super) fn offset(&self) -> usize {
        self.reader.offset() as usize
    }

    /// The name of padding that is as long as another part.
    #[cfg(any(feature = "repair", feature = "matroska"))]
    pub(super) const fn padding_like(name: u8) -> u8 {
        name & (Self::IS_ODD | Self::IS_LONG)
    }

    /// Appends a short part.
    #[cfg(feature = "repair")]
    pub(super) fn write(kind: PartKind, body: &[u8], out: &mut Vec<u8>) {
        let is_odd = body.len() % 2 == 1;
        out.push(kind.to_byte() | if is_odd { Self::IS_ODD } else { 0 });
        out.push(body.len().div_ceil(2) as u8);
        out.extend_from_slice(body);
        if is_odd {
            out.push(0);
        }
    }
}

impl<'a> Iterator for Parts<'a> {
    type Item = Result<(PartKind, &'a [u8]), Fault>;

    fn next(&mut self) -> Option<Self::Item> {
        let [name, low] = self.reader.array().ok()?;
        let mut read_body = || {
            let mut words = usize::from(low);
            if name & Self::IS_LONG != 0 {
                let [middle, high] = self.reader.array().ok()?.map(usize::from);
                words |= middle << 8 | high << 16;
            }
            let body = self.reader.bytes(words * 2).ok()?;
            let odd = usize::from(name & Self::IS_ODD != 0);
            body.get(..body.len().checked_sub(odd)?)
        };
        let body = read_body().ok_or("a part of a block is longer than the block");
        Some(body.map(|body| (PartKind::from_byte(name), body)))
    }
}

/// The sum that stands behind these bytes of a block.
pub(super) fn checksum_of(data: &[u8]) -> u32 {
    data.as_chunks().0.iter().fold(u32::MAX, |sum, &word| {
        sum.wrapping_mul(3).wrapping_add(u16::from_le_bytes(word).into())
    })
}

/// Compares the checksum of a whole block when it has one, as those of version 5 do.
pub(crate) fn verify(header: &Block, block: &[u8]) -> Result<(), Fault> {
    const WRONG: Fault = "the checksum of a block is wrong";
    let mut parts = Parts::new(block);
    loop {
        let before = parts.offset();
        let Some(part) = parts.next() else {
            let is_missing = header.has(flag::HAS_CHECKSUM);
            return if is_missing {
                Err("the checksum of a block is missing")
            } else {
                Ok(())
            };
        };
        let (kind, body) = part?;
        if kind != PartKind::Checksum {
            continue;
        }
        let sum = checksum_of(block.get(..before).unwrap_or_default());
        let is_right = match *body {
            [a, b, c, d] => sum == u32::from_le_bytes([a, b, c, d]),
            [a, b] => (sum ^ sum >> 16) as u16 == u16::from_le_bytes([a, b]),
            _ => false,
        };
        return is_right.then_some(()).ok_or(WRONG);
    }
}
