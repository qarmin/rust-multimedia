use alloc::vec::Vec;

use super::{
    EXTENSION_BYTES, GUID_OF_DFPWM, GUID_TAIL, OTHER_GUIDS, TAG_ALAW, TAG_CREATIVE_ADPCM, TAG_DIALOGIC_ADPCM,
    TAG_EXTENSIBLE, TAG_FLOAT, TAG_G722, TAG_G726, TAG_GSM, TAG_IMA_ADPCM, TAG_MS_ADPCM, TAG_MULAW, TAG_OKI_ADPCM,
    TAG_PCM, TAG_YAMAHA_ADPCM,
};
use crate::{
    bytes::ByteReader,
    containers::blocks::BlockFormat,
    control::Limits,
    error::{Error, Result},
    media::{AdpcmKind, Codec, CodecId, Endian, GsmPacking, PcmEncoding, PcmLayout},
    samples::Channels,
};

const BITS_PER_BYTE: u16 = 8;
const ADPCM_BITS: u16 = 4;
const MAX_PCM_BYTES: u16 = 8;

/// Reads the `fmt ` chunk.
pub(super) fn parse(data: &[u8], offset: u64, endian: Endian, limits: &Limits) -> Result<BlockFormat> {
    let mut reader = ByteReader::new(data, offset, endian, "the format chunk");
    let mut tag = reader.u16()?;
    let channel_count = reader.u16()?;
    let sample_rate = reader.u32()?;
    let _bytes_per_second = reader.u32()?;
    let block_align = reader.u16()?;
    // A chunk of 14 bytes, the original `WAVEFORMAT`, has no bits per sample.
    let mut bits = reader.u16().unwrap_or_default();
    if channel_count == 0 || sample_rate == 0 {
        let what = "the format chunk has no channels or no sample rate";
        return Err(Error::damaged(what, offset));
    }
    if channel_count > limits.max_channels {
        return Err(Error::limit("the number of channels", limits.max_channels));
    }

    let extra_len = usize::from(reader.u16().unwrap_or_default());
    let mut extra_start = reader;
    let mut extra_bytes = extra_len;
    let mut channels = Channels::new(channel_count);
    let container_bits = bits;
    let mut is_dfpwm = false;
    if tag == TAG_EXTENSIBLE && extra_len >= usize::from(EXTENSION_BYTES) {
        let valid_bits = reader.u16()?;
        channels = Channels::with_mask(channel_count, reader.u32()?);
        let guid = reader.array()?;
        is_dfpwm = guid == GUID_OF_DFPWM;
        tag = tag_of_guid(guid, endian).unwrap_or(tag);
        if (1..=bits).contains(&valid_bits) {
            bits = valid_bits;
        }
        // What the codec needs follows, as ffmpeg writes it for AAC with more than two channels.
        extra_start = reader;
        extra_bytes -= usize::from(EXTENSION_BYTES);
    }

    let layout = PcmFields {
        tag,
        bits,
        container_bits,
        channel_count,
        block_align,
        endian,
    }
    .layout();
    let codec = match (layout, tag, container_bits) {
        _ if is_dfpwm => Codec::Adpcm(AdpcmKind::Dfpwm),
        (Some(layout), ..) => Codec::Pcm(layout),
        (None, TAG_MS_ADPCM, ADPCM_BITS) => Codec::Adpcm(AdpcmKind::Microsoft),
        (None, TAG_IMA_ADPCM, ADPCM_BITS) => Codec::Adpcm(AdpcmKind::Ima),
        (None, TAG_IMA_ADPCM, bits) => match u8::try_from(bits) {
            Ok(bits) if AdpcmKind::IMA_BITS.contains(&bits) => Codec::Adpcm(AdpcmKind::ImaOf { bits }),
            _ => Codec::Other(CodecId::Wave(tag)),
        },
        (None, TAG_YAMAHA_ADPCM, ADPCM_BITS) => Codec::Adpcm(AdpcmKind::Yamaha),
        (None, TAG_CREATIVE_ADPCM, ADPCM_BITS) => Codec::Adpcm(AdpcmKind::Creative),
        (None, TAG_DIALOGIC_ADPCM | TAG_OKI_ADPCM, ADPCM_BITS) => Codec::Adpcm(AdpcmKind::Dialogic),
        (None, TAG_GSM, _)
            if channel_count == 1 && u32::from(block_align).is_multiple_of(GsmPacking::Bytes65.packet_bytes()) =>
        {
            Codec::Gsm(GsmPacking::Bytes65)
        }
        (None, TAG_G722, _) => Codec::Adpcm(AdpcmKind::G722),
        (None, TAG_G726, bits) => match u8::try_from(bits) {
            Ok(bits) if AdpcmKind::G726_BITS.contains(&bits) => Codec::Adpcm(AdpcmKind::G726 {
                bits,
                endian: Endian::Big,
            }),
            _ => Codec::Other(CodecId::Wave(tag)),
        },
        _ => Codec::Other(CodecId::Wave(tag)),
    };
    if let Codec::Adpcm(kind) = codec
        && !kind.is_stream()
        && kind.samples_in(u64::from(block_align), channel_count) == 0
    {
        let what = "the blocks of sound are too short for their headers";
        return Err(Error::damaged(what, offset));
    }
    let block_bytes = match (layout, codec) {
        (Some(layout), _) => u32::from(layout.bytes) * u32::from(channel_count),
        // Codes of eight samples fill whole bytes.
        (_, Codec::Adpcm(AdpcmKind::G726 { bits, .. })) => bits.into(),
        (_, Codec::Adpcm(kind)) if kind.is_stream() => 1,
        (_, Codec::Gsm(packing)) => packing.packet_bytes(),
        _ => block_align.max(1).into(),
    };
    let extra = if layout.is_some() {
        Vec::new()
    } else {
        let available = data.len().saturating_sub((extra_start.offset() - offset) as usize);
        extra_start.bytes(extra_bytes.min(available))?.to_vec()
    };
    Ok(BlockFormat {
        codec,
        sample_rate,
        channels,
        block_bytes,
        codec_config: extra,
    })
}

/// `WAVEFORMATEX` outside of a WAV file.
#[cfg(any(feature = "avi", feature = "matroska"))]
pub(in crate::containers) fn parse_little_endian(data: &[u8], offset: u64, limits: &Limits) -> Result<BlockFormat> {
    parse(data, offset, Endian::Little, limits)
}

/// The fields that every description has, for PCM of this kind.
#[cfg(feature = "repair")]
pub(super) fn plain(layout: PcmLayout, channels: u16, sample_rate: u32) -> Vec<u8> {
    let tag = match layout.encoding {
        PcmEncoding::Signed | PcmEncoding::Unsigned => TAG_PCM,
        PcmEncoding::Float => TAG_FLOAT,
        PcmEncoding::ALaw => TAG_ALAW,
        PcmEncoding::MuLaw => TAG_MULAW,
    };
    let bytes = u16::from(layout.bytes);
    let block = bytes.saturating_mul(channels);
    let mut out = Vec::new();
    out.extend(tag.to_le_bytes());
    out.extend(channels.to_le_bytes());
    out.extend(sample_rate.to_le_bytes());
    out.extend(sample_rate.saturating_mul(block.into()).to_le_bytes());
    out.extend(block.to_le_bytes());
    out.extend((bytes * BITS_PER_BYTE).to_le_bytes());
    out
}

/// The format tag of a codec with this GUID, which mostly begins with it.
fn tag_of_guid(guid: [u8; 16], endian: Endian) -> Option<u16> {
    if let Some((_, tag)) = OTHER_GUIDS.iter().find(|(other, _)| *other == guid) {
        return Some(*tag);
    }
    let [first, second, tail @ ..] = guid;
    // Only the first fields of a GUID follow the byte order of the file; RIFX files that differ in them are not known.
    (tail == GUID_TAIL).then_some(match endian {
        Endian::Little => u16::from_le_bytes([first, second]),
        Endian::Big => u16::from_be_bytes([first, second]),
    })
}

struct PcmFields {
    tag: u16,
    bits: u16,
    container_bits: u16,
    channel_count: u16,
    block_align: u16,
    endian: Endian,
}

impl PcmFields {
    /// `None` when the samples are not PCM of a known layout.
    fn layout(&self) -> Option<PcmLayout> {
        let bytes = self.bytes_per_sample();
        let full_bits = bytes.saturating_mul(BITS_PER_BYTE);
        let (encoding, bits) = match self.tag {
            TAG_PCM if self.bits == 0 || bytes > MAX_PCM_BYTES => return None,
            // Samples that fit a byte are unsigned, wider ones are signed.
            TAG_PCM if bytes == 1 => (PcmEncoding::Unsigned, self.bits),
            TAG_PCM => (PcmEncoding::Signed, self.bits),
            TAG_FLOAT if bytes == 4 || bytes == 8 => (PcmEncoding::Float, full_bits),
            TAG_ALAW if bytes == 1 => (PcmEncoding::ALaw, full_bits),
            TAG_MULAW if bytes == 1 => (PcmEncoding::MuLaw, full_bits),
            _ => return None,
        };
        Some(PcmLayout {
            encoding,
            endian: self.endian,
            bytes: bytes as u8,
            bits: bits as u8,
        })
    }

    /// The block tells the size when it fits the bits, for example 24 bits in 4 bytes; a wrong block is ignored.
    fn bytes_per_sample(&self) -> u16 {
        let needed = self.container_bits.div_ceil(BITS_PER_BYTE).max(1);
        let from_block = self.block_align / self.channel_count;
        let fits = self.block_align.is_multiple_of(self.channel_count) && from_block >= needed;
        if fits && from_block <= MAX_PCM_BYTES {
            from_block
        } else {
            needed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(tag: u16, channels: u16, block_align: u16, bits: u16) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend(tag.to_le_bytes());
        data.extend(channels.to_le_bytes());
        data.extend(44_100_u32.to_le_bytes());
        data.extend(0_u32.to_le_bytes());
        data.extend(block_align.to_le_bytes());
        data.extend(bits.to_le_bytes());
        data
    }

    fn extensible(channels: u16, block_align: u16, bits: u16, valid_bits: u16, mask: u32) -> Vec<u8> {
        let mut data = fields(TAG_EXTENSIBLE, channels, block_align, bits);
        data.extend(EXTENSION_BYTES.to_le_bytes());
        data.extend(valid_bits.to_le_bytes());
        data.extend(mask.to_le_bytes());
        data.extend(TAG_PCM.to_le_bytes());
        data.extend(GUID_TAIL);
        data
    }

    fn layout_of(data: &[u8]) -> (u8, u8) {
        match parse(data, 0, Endian::Little, &Limits::default()).unwrap().codec {
            Codec::Pcm(layout) => (layout.bytes, layout.bits),
            other => panic!("not PCM: {other}"),
        }
    }

    #[test]
    fn the_container_of_a_sample_may_be_wider_than_its_bits() {
        assert_eq!(layout_of(&fields(TAG_PCM, 2, 4, 16)), (2, 16));
        assert_eq!(layout_of(&fields(TAG_PCM, 2, 8, 24)), (4, 24));
        assert_eq!(layout_of(&fields(TAG_PCM, 1, 2, 12)), (2, 12));
        assert_eq!(layout_of(&extensible(2, 6, 24, 20, 3)), (3, 20));
        assert_eq!(layout_of(&extensible(2, 6, 24, 0, 3)), (3, 24));
    }

    #[test]
    fn a_wrong_block_size_is_ignored() {
        assert_eq!(layout_of(&fields(TAG_PCM, 2, 1, 16)), (2, 16));
        assert_eq!(layout_of(&fields(TAG_PCM, 2, 0, 16)), (2, 16));
        assert_eq!(layout_of(&fields(TAG_PCM, 1, 4096, 16)), (2, 16));
    }

    #[test]
    fn other_codecs_keep_their_tag_and_extra_bytes() {
        let mut data = fields(0x50, 1, 256, 4);
        data.extend(2_u16.to_le_bytes());
        data.extend([0xf9, 1]);
        let format = parse(&data, 0, Endian::Little, &Limits::default()).unwrap();
        assert_eq!(format.codec, Codec::Other(CodecId::Wave(0x50)));
        assert_eq!(
            (format.block_bytes, format.codec_config.as_slice()),
            (256, [0xf9, 1].as_slice())
        );
    }

    #[test]
    fn extra_bytes_follow_the_extensible_form() {
        const TAG_AAC: u16 = 0xff;
        let mut data = fields(TAG_EXTENSIBLE, 6, 1536, 16);
        data.extend((EXTENSION_BYTES + 2).to_le_bytes());
        data.extend([0, 0, 0x3f, 0, 0, 0]);
        data.extend(TAG_AAC.to_le_bytes());
        data.extend(GUID_TAIL);
        data.extend([0x12, 0x30]);
        let format = parse(&data, 0, Endian::Little, &Limits::default()).unwrap();
        assert_eq!(format.codec, Codec::Other(CodecId::Wave(TAG_AAC)));
        assert_eq!(format.codec_config, [0x12, 0x30]);
    }

    #[test]
    fn senseless_values_are_damage() {
        let parse = |data: &[u8]| super::parse(data, 0, Endian::Little, &Limits::default());
        assert!(parse(&fields(TAG_PCM, 0, 4, 16)).unwrap_err().is_damage());
        assert!(parse(&fields(TAG_PCM, 2, 4, 16)[..10]).unwrap_err().is_damage());
        assert!(!parse(&fields(TAG_PCM, 5000, 4, 16)).unwrap_err().is_damage());
        assert!(matches!(
            parse(&fields(TAG_PCM, 1, 4, u16::MAX)).unwrap().codec,
            Codec::Other(_)
        ));
    }
}
