//! What AIFF, CAF and QuickTime have in common: layouts of channels and configurations of codecs.

#[cfg(any(feature = "mp4", feature = "caf", feature = "matroska"))]
use crate::error::Result;
use crate::{bytes::ByteReader, media::Endian, samples::Channels};

/// Object type of layers I to III.
#[cfg(any(feature = "mp4", feature = "caf", feature = "matroska"))]
pub(crate) const MPEG_1_AUDIO: u8 = 0x6b;

/// Channels of the chunks `CHAN` and `chan`, as far as they have the order of WAV.
#[cfg(any(feature = "aiff", feature = "caf"))]
pub(super) fn channels(data: &[u8]) -> Option<Channels> {
    const USE_BITMAP: u32 = 1 << 16;
    const MPEG_5_1_A: u32 = 121 << 16 | 6;
    const SURROUND_5_1: u32 = 0x3f;
    let mut reader = ByteReader::new(data, 0, Endian::Big, "the channel layout");
    let (tag, bitmap) = (reader.u32().ok()?, reader.u32().ok()?);
    let mask = match tag {
        USE_BITMAP => bitmap,
        MPEG_5_1_A => SURROUND_5_1,
        _ => return None,
    };
    Some(Channels::with_mask(mask.count_ones() as u16, mask)).filter(|channels| channels.speakers().is_some())
}

/// The object type and the configuration of the decoder in `esds`, a tree of descriptors.
#[cfg(any(feature = "mp4", feature = "caf", feature = "matroska"))]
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

#[cfg(all(feature = "aac", any(feature = "mp4", feature = "caf", feature = "matroska")))]
pub(super) fn describe_aac(config: &[u8]) -> Option<(u32, Channels)> {
    let config = crate::codecs::aac::AacConfig::parse(config).ok()?;
    Some((config.sample_rate, config.channels()))
}

#[cfg(all(not(feature = "aac"), any(feature = "mp4", feature = "caf", feature = "matroska")))]
pub(super) const fn describe_aac(_config: &[u8]) -> Option<(u32, Channels)> {
    None
}

#[cfg(all(feature = "alac", any(feature = "mp4", feature = "caf", feature = "matroska")))]
pub(super) fn describe_alac(config: &[u8]) -> Option<(u32, Channels, u8)> {
    let config = crate::codecs::alac::AlacConfig::parse(config).ok()?;
    Some((config.sample_rate, config.channels(), config.bits))
}

#[cfg(all(not(feature = "alac"), any(feature = "mp4", feature = "caf", feature = "matroska")))]
pub(super) const fn describe_alac(_config: &[u8]) -> Option<(u32, Channels, u8)> {
    None
}

#[cfg(all(feature = "flac", any(feature = "mp4", feature = "caf", feature = "matroska")))]
pub(super) fn describe_flac(config: &[u8]) -> Option<(u32, Channels, u8)> {
    use crate::codecs::flac::{StreamInfo, channel_layout};
    let format = StreamInfo::parse(config, 0).ok()?.format;
    Some((format.sample_rate, channel_layout(format.channels), format.bits))
}

#[cfg(all(not(feature = "flac"), any(feature = "mp4", feature = "caf", feature = "matroska")))]
pub(super) const fn describe_flac(_config: &[u8]) -> Option<(u32, Channels, u8)> {
    None
}

#[cfg(all(test, feature = "aiff"))]
mod tests {
    use super::*;

    #[test]
    fn layouts_in_the_order_of_wav() {
        assert_eq!(
            channels(&[0, 121, 0, 6, 0, 0, 0, 0]),
            Some(Channels::with_mask(6, 0x3f))
        );
        assert_eq!(
            channels(&[0, 1, 0, 0, 0, 0, 0, 0x33]),
            Some(Channels::with_mask(4, 0x33))
        );
        assert_eq!(channels(&[0, 124, 0, 6, 0, 0, 0, 0]), None);
        assert_eq!(channels(&[0, 1]), None);
    }
}
