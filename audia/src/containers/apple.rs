//! What CAF, MP4 and Matroska have in common: configurations of codecs.

use crate::{bytes::ByteReader, error::Result, samples::Channels};

/// Object type of layers I to III.
pub(crate) const MPEG_1_AUDIO: u8 = 0x6b;

/// The object type and the configuration of the decoder in `esds`, a tree of descriptors.
pub(super) fn read_descriptors<'a>(data: &mut ByteReader<'a>) -> Result<Option<(u8, &'a [u8])>> {
    const STREAM: u8 = 3;
    const DECODER: u8 = 4;
    const DECODER_CONFIG: u8 = 5;
    /// Buffers and bit rates behind the object type.
    const DECODER_FIELDS_BYTES: usize = 12;
    let mut object_type = None;
    while data.left() > 0 {
        let [tag] = data.array()?;
        let mut len = 0;
        for _ in 0..4 {
            let [byte] = data.array()?;
            len = len << 7 | usize::from(byte & 0x7f);
            if byte & 0x80 == 0 {
                break;
            }
        }
        match tag {
            STREAM => {
                let [_, _, flags] = data.array()?;
                if flags & 0x80 != 0 {
                    data.bytes(2)?;
                }
                if flags & 0x40 != 0 {
                    let [len] = data.array()?;
                    data.bytes(usize::from(len))?;
                }
                if flags & 0x20 != 0 {
                    data.bytes(2)?;
                }
            }
            DECODER => {
                let [found] = data.array()?;
                data.bytes(DECODER_FIELDS_BYTES)?;
                object_type = Some(found);
            }
            DECODER_CONFIG => {
                let config = data.bytes(len.min(data.left()))?;
                return Ok(object_type.map(|object_type| (object_type, config)));
            }
            _ => {
                data.bytes(len.min(data.left()))?;
            }
        }
    }
    Ok(object_type.map(|object_type| (object_type, &[][..])))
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

#[cfg(feature = "alac")]
pub(super) fn describe_alac(config: &[u8]) -> Option<(u32, Channels, u8)> {
    let config = crate::codecs::alac::AlacConfig::parse(config).ok()?;
    Some((config.sample_rate, config.channels(), config.bits))
}

#[cfg(not(feature = "alac"))]
pub(super) const fn describe_alac(_config: &[u8]) -> Option<(u32, Channels, u8)> {
    None
}

#[cfg(feature = "flac")]
pub(super) fn describe_flac(config: &[u8]) -> Option<(u32, Channels, u8)> {
    use crate::codecs::flac::{StreamInfo, channel_layout};
    let format = StreamInfo::parse(config, 0).ok()?.format;
    Some((format.sample_rate, channel_layout(format.channels), format.bits))
}

#[cfg(not(feature = "flac"))]
pub(super) const fn describe_flac(_config: &[u8]) -> Option<(u32, Channels, u8)> {
    None
}
