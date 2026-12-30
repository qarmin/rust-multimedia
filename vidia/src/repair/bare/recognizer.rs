//! Telling the NAL units of a known stream from other data.

use super::sets::ParameterSets;
pub(super) use crate::decoders::common::stream_units::{Slice, UnitKind};
#[cfg(feature = "h264")]
use crate::decoders::h264;
#[cfg(feature = "hevc")]
use crate::decoders::hevc;
use crate::{
    decoders::common::stream_units::{HEADER_BYTES, has_start_code, without_filling},
    media::VideoCodec,
};

pub(super) enum Recognizer {
    #[cfg(feature = "h264")]
    H264(h264::Recognizer),
    #[cfg(feature = "hevc")]
    Hevc(hevc::Recognizer),
}

impl Recognizer {
    pub(super) fn new(sets: &ParameterSets) -> Option<Self> {
        match sets.codec {
            #[cfg(feature = "h264")]
            VideoCodec::H264 => h264::Recognizer::new(&sets.units).map(Self::H264),
            #[cfg(feature = "hevc")]
            VideoCodec::Hevc => hevc::Recognizer::new(&sets.units).map(Self::Hevc),
            _ => None,
        }
    }

    /// What a unit is, `None` when it cannot be one of this stream.
    pub(super) fn classify(&self, unit: &[u8]) -> Option<UnitKind> {
        let unit = without_filling(unit)?;
        let head = unit.get(..HEADER_BYTES).unwrap_or(unit);
        let kind = match self {
            #[cfg(feature = "h264")]
            Self::H264(recognizer) => recognizer.classify(head, unit.len()),
            #[cfg(feature = "hevc")]
            Self::Hevc(recognizer) => recognizer.classify(head, unit.len()),
        }?;
        (!has_start_code(unit)).then_some(kind)
    }
}
