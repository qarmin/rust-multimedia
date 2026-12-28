//! Streams of encoders that write the parameter sets themselves and tell little about them, as those behind an interface of
//! the system do.

use crate::{
    decoders::common::{error::Result, media::VideoCodec},
    encoders::common::{Codec, EncoderConfig, Look},
    hw::{decoder::refused, first_picture::check_first, packets},
};

/// Smaller pictures are encoded fast without hardware, and drivers have different smallest sizes.
pub(crate) const SMALLEST_SIDE: u32 = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    H264,
    Hevc,
}

impl Kind {
    /// With the bits of the samples.
    pub(crate) const STREAMS: [(Self, u8); 3] = [(Self::H264, 8), (Self::Hevc, 8), (Self::Hevc, 10)];

    pub(crate) const fn of(codec: Codec) -> Option<Self> {
        match codec {
            Codec::H264 => Some(Self::H264),
            Codec::Hevc => Some(Self::Hevc),
            _ => None,
        }
    }

    pub(crate) const fn codec(self) -> Codec {
        match self {
            Self::H264 => Codec::H264,
            Self::Hevc => Codec::Hevc,
        }
    }

    pub(crate) const fn video_codec(self) -> VideoCodec {
        match self {
            Self::H264 => VideoCodec::H264,
            Self::Hevc => VideoCodec::Hevc,
        }
    }

    pub(crate) fn packet(self, picture: &[u8]) -> Result<Vec<u8>> {
        match self {
            Self::H264 => packets::h264(picture),
            Self::Hevc => packets::hevc(picture),
        }
    }

    fn record(self, headers: &[u8], bit_depth: u8) -> Result<Vec<u8>> {
        match self {
            Self::H264 => packets::record_of_h264(headers),
            Self::Hevc => packets::record_of_hevc(headers, bit_depth),
        }
    }

    pub(crate) fn is_key(self, picture: &[u8]) -> bool {
        match self {
            Self::H264 => packets::is_key_of_h264(picture),
            Self::Hevc => packets::is_key_of_hevc(picture),
        }
    }
}

/// What the parameter sets of a stream say, which the container has only once.
pub(crate) struct Headers {
    kind: Kind,
    config: EncoderConfig,
    /// Empty until the first picture is encoded.
    record: Vec<u8>,
}

impl Headers {
    pub(crate) const fn new(kind: Kind, config: EncoderConfig) -> Self {
        Self {
            kind,
            config,
            record: Vec::new(),
        }
    }

    pub(crate) fn record(&self) -> &[u8] {
        &self.record
    }

    /// The packet of a picture, whose units have start codes. The parameter sets of the first one are kept, and those of all
    /// later ones have to be the same. `announced` are sets that were told apart from the pictures.
    pub(crate) fn packet(&mut self, picture: &[u8], announced: &[u8], look: Look) -> Result<Vec<u8>> {
        let packet = self.kind.packet(picture)?;
        if self.record.is_empty() {
            // the sets in front of the picture count more than those that were announced
            let headers = [picture, announced].concat();
            let record = self.kind.record(&headers, self.config.bit_depth)?;
            check_first(self.kind.codec(), &self.config, &record, &packet, look)?;
            self.record = record;
        } else if let Ok(record) = self.kind.record(picture, self.config.bit_depth)
            && record != self.record
        {
            return Err(refused("the driver changed the headers of the stream"));
        }
        Ok(packet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_stand_for_their_codecs() {
        for (kind, _) in Kind::STREAMS {
            assert_eq!(Kind::of(kind.codec()), Some(kind));
        }
        assert_eq!(Kind::of(Codec::Av1), None);
        assert_eq!(Kind::Hevc.video_codec(), VideoCodec::Hevc);
        assert!(Kind::H264.is_key(&[0, 0, 1, 0x65, 4]));
        assert!(!Kind::Hevc.is_key(&[0, 0, 1, 0x02, 1, 7]));
    }

    #[test]
    fn a_first_picture_that_cannot_be_decoded_is_refused() {
        let config = EncoderConfig::new(SMALLEST_SIDE, SMALLEST_SIDE, 25);
        let mut headers = Headers::new(Kind::H264, config);
        let look = Look::default();
        let picture = [0, 0, 1, 0x65, 4];
        headers.packet(&picture, &[], look).unwrap_err();
        let sets = [0, 0, 1, 0x67, 100, 0, 30, 0xFF, 0, 0, 1, 0x68, 0xFF];
        headers.packet(&picture, &sets, look).unwrap_err();
        assert!(headers.record().is_empty());
    }
}
