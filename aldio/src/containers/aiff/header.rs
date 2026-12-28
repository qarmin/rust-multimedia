use alloc::vec::Vec;

use crate::{
    bytes::ByteReader,
    containers::{blocks::BlockFormat, riff::ChunkId},
    control::Limits,
    error::{Error, Result},
    media::{AdpcmKind, Codec, CodecId, Endian, GsmPacking, PcmEncoding, PcmLayout},
    samples::Channels,
};

/// Place of the number of samples inside of the common chunk.
pub(super) const FRAMES_OFFSET: u64 = 2;
const BITS_PER_BYTE: u16 = 8;
const MAX_INT_BITS: u16 = 64;

/// The chunk that describes the sound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Common {
    pub(super) format: BlockFormat,
    /// Samples of one channel, for some codecs packets.
    pub(super) frames: u32,
}

impl Common {
    pub(super) fn parse(data: &[u8], offset: u64, is_aifc: bool, limits: &Limits) -> Result<Self> {
        let mut reader = ByteReader::new(data, offset, Endian::Big, "the common chunk");
        let channel_count = reader.u16()?;
        let frames = reader.u32()?;
        let bits = reader.u16()?;
        let rate = rate_from_extended(reader.array()?);
        let codec = if is_aifc { reader.array()? } else { *b"NONE" };
        let Some(sample_rate) = rate.filter(|_| channel_count > 0) else {
            let what = "the common chunk has no channels or a senseless sample rate";
            return Err(Error::damaged(what, offset));
        };
        if channel_count > limits.max_channels {
            return Err(Error::limit("the number of channels", limits.max_channels));
        }
        let layout = pcm_layout(codec, bits);
        let (codec, block_bytes) = match (layout, &codec) {
            (Some(layout), _) => (Codec::Pcm(layout), u32::from(layout.bytes)),
            (None, b"ima4") => (
                Codec::Adpcm(AdpcmKind::QuickTime),
                AdpcmKind::QUICKTIME_BLOCK_BYTES as u32,
            ),
            (None, b"agsm" | b"GSM ") if channel_count == 1 => {
                (Codec::Gsm(GsmPacking::Bytes33), GsmPacking::Bytes33.packet_bytes())
            }
            (None, _) => (Codec::Other(CodecId::FourCc(codec)), 1),
        };
        Ok(Self {
            format: BlockFormat {
                codec,
                sample_rate,
                channels: Channels::new(channel_count),
                block_bytes: block_bytes * u32::from(channel_count),
                codec_config: Vec::new(),
            },
            frames,
        })
    }
}

fn pcm_layout(codec: ChunkId, bits: u16) -> Option<PcmLayout> {
    let layout = |encoding, endian, bits: u16| PcmLayout {
        encoding,
        endian,
        bytes: bits.div_ceil(BITS_PER_BYTE) as u8,
        bits: bits as u8,
    };
    let int_bits = Some(bits).filter(|bits| (1..=MAX_INT_BITS).contains(bits));
    Some(match &codec {
        b"NONE" | b"twos" => layout(PcmEncoding::Signed, Endian::Big, int_bits?),
        b"sowt" => layout(PcmEncoding::Signed, Endian::Little, int_bits?),
        b"raw " => layout(PcmEncoding::Unsigned, Endian::Big, 8),
        b"in24" => layout(PcmEncoding::Signed, Endian::Big, 24),
        b"in32" => layout(PcmEncoding::Signed, Endian::Big, 32),
        b"42ni" => layout(PcmEncoding::Signed, Endian::Little, 24),
        b"23ni" => layout(PcmEncoding::Signed, Endian::Little, 32),
        b"fl32" | b"FL32" => layout(PcmEncoding::Float, Endian::Big, 32),
        b"fl64" | b"FL64" => layout(PcmEncoding::Float, Endian::Big, 64),
        b"alaw" | b"ALAW" => layout(PcmEncoding::ALaw, Endian::Big, 8),
        b"ulaw" | b"ULAW" => layout(PcmEncoding::MuLaw, Endian::Big, 8),
        _ => return None,
    })
}

/// The rate is a floating point number of 80 bits: sign and exponent, then 64 bits whose highest one is the 1 in front of the point.
fn rate_from_extended(bytes: [u8; 10]) -> Option<u32> {
    const BIAS: u16 = 16383;
    const MANTISSA_BITS: u16 = 64;
    let [sign, low, mantissa @ ..] = bytes;
    // A sign is refused as well, because it makes the exponent too large.
    let exponent = u16::from_be_bytes([sign, low]).checked_sub(BIAS)?;
    let shift = u32::from(MANTISSA_BITS.checked_sub(1 + exponent)?);
    let mantissa = u64::from_be_bytes(mantissa);
    let half = 1_u64 << shift >> 1;
    let rate = mantissa.checked_add(half).unwrap_or(mantissa) >> shift;
    u32::try_from(rate).ok().filter(|&rate| rate > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_of_80_bits() {
        let rate = |exponent: u16, mantissa: u64| {
            let mut bytes = [0; 10];
            bytes[..2].copy_from_slice(&exponent.to_be_bytes());
            bytes[2..].copy_from_slice(&mantissa.to_be_bytes());
            rate_from_extended(bytes)
        };
        assert_eq!(rate(0x400e, 0xac44 << 48), Some(44_100));
        assert_eq!(rate(0x400f, 0xbb80 << 48), Some(96_000));
        assert_eq!(rate(0x400d, 0xad9c_0000_0000_0000), Some(22_222));
        assert_eq!(rate(0x3fff, 1 << 63), Some(1));
        assert_eq!(rate(0xc00e, 0xac44 << 48), None);
        assert_eq!(rate(0x7fff, u64::MAX), None);
        assert_eq!(rate(0, 0), None);
    }
}
