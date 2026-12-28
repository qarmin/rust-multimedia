//! What the muxers need to know about sound that somebody else encoded.

use crate::encoders::common::{Error, Result};

const OPUS_MAGIC: &[u8] = b"OpusHead";
/// Bytes of an `OpusHead` for one or two channels, RFC 7845 section 5.1.
pub(crate) const OPUS_HEAD: usize = 19;
/// Where it has the family of its mapping of channels; every other one than zero brings a table.
pub(crate) const OPUS_FAMILY_AT: usize = 18;
const OPUS_RATE: u32 = 48_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SoundCodec {
    /// Frames without ADTS headers.
    Aac,
    Opus,
    Flac,
    /// MPEG-1 and MPEG-2, layer 3.
    Mp3,
}

/// The sound that goes along with the video, one packet for each frame of its codec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundStream {
    pub codec: SoundCodec,
    /// Samples of each channel in a second, 48000 for all Opus.
    pub sample_rate: u32,
    pub channels: u16,
    /// Samples of each channel at the start that the encoder added and nobody should hear, 1024 or more with AAC. For Opus
    /// the same number as in its `OpusHead`.
    pub lead: u32,
    /// The `AudioSpecificConfig` for AAC, the `OpusHead` for Opus, `fLaC` with the blocks of metadata for FLAC, and nothing
    /// for MP3.
    pub codec_config: Vec<u8>,
}

impl SoundStream {
    pub(crate) fn check(&self) -> Result<()> {
        /// The marker, the head of a block and `STREAMINFO`.
        const FLAC_LEAST: usize = 4 + 4 + 34;
        const AAC_LEAST: usize = 2;
        let config = &self.codec_config;
        let is_described = match self.codec {
            SoundCodec::Aac => config.len() >= AAC_LEAST,
            SoundCodec::Opus => {
                self.sample_rate == OPUS_RATE && config.starts_with(OPUS_MAGIC) && self.has_opus_table()
            }
            SoundCodec::Flac => config.starts_with(b"fLaC") && config.len() >= FLAC_LEAST,
            SoundCodec::Mp3 => config.is_empty(),
        };
        if is_described && self.sample_rate > 0 && self.channels > 0 {
            Ok(())
        } else {
            Err(Error::Unsupported(format!(
                "{:?} with other settings than it has to have",
                self.codec
            )))
        }
    }

    fn has_opus_table(&self) -> bool {
        /// Numbers of streams in front of a byte for each channel.
        const COUNTS: usize = 2;
        let table = match self.codec_config.get(OPUS_FAMILY_AT) {
            Some(0) => 0,
            _ => COUNTS + usize::from(self.channels),
        };
        self.codec_config.len() == OPUS_HEAD + table
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_without_its_settings_is_refused() {
        let mut head = b"OpusHead\x01\x02\x38\x01\x80\xBB\0\0\0\0\0".to_vec();
        let stream = |codec, sample_rate, codec_config: &[u8]| SoundStream {
            codec,
            sample_rate,
            channels: 2,
            lead: 0,
            codec_config: codec_config.to_vec(),
        };
        stream(SoundCodec::Aac, 44_100, &[0x12, 0x10]).check().unwrap();
        stream(SoundCodec::Mp3, 44_100, &[]).check().unwrap();
        stream(SoundCodec::Opus, 48_000, &head).check().unwrap();
        assert!(stream(SoundCodec::Opus, 44_100, &head).check().is_err());
        assert!(stream(SoundCodec::Aac, 44_100, &[]).check().is_err());
        assert!(stream(SoundCodec::Mp3, 0, &[]).check().is_err());
        assert!(stream(SoundCodec::Flac, 44_100, b"fLaC").check().is_err());
        head[OPUS_FAMILY_AT] = 1;
        assert!(stream(SoundCodec::Opus, 48_000, &head).check().is_err());
        head.extend([1, 1, 0, 1]);
        stream(SoundCodec::Opus, 48_000, &head).check().unwrap();
    }
}
