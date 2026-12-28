//! Forms in which types are stored whose parts depend on each other (feature `serde`), so that nothing that was stored elsewhere or changed by hand can break them.

use alloc::{borrow::ToOwned, string::String};
use core::time::Duration;

use serde::{Deserialize, Deserializer, Serialize};

use crate::{
    error::{Error, ErrorKind},
    media::{CodecId, TimeBase},
    samples::{Channels, Speakers},
};

const UNKNOWN: &str = "unknown";
/// All names of [`CodecId::Named`]. One that is missing here is read as unknown.
const NAMES: [&str; 15] = [
    UNKNOWN,
    "compressed or encrypted packets",
    "dts",
    "mlp",
    "quicktime",
    "truehd",
    "tta",
    "wave",
    "wavpack",
    "wavpack of an unknown version",
    "wmalossless",
    "wmapro",
    "wmav1",
    "wmav2",
    "wmavoice",
];

#[derive(Deserialize)]
#[serde(rename = "CodecId")]
enum StoredCodecId {
    Wave(u16),
    FourCc([u8; 4]),
    Named(String),
}

// Written by hand, because the derived one would only read from text that lives for ever.
impl<'de> Deserialize<'de> for CodecId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match StoredCodecId::deserialize(deserializer)? {
            StoredCodecId::Wave(tag) => Self::Wave(tag),
            StoredCodecId::FourCc(code) => Self::FourCc(code),
            StoredCodecId::Named(name) => {
                let known = NAMES.iter().copied().find(|&known| known == name);
                Self::Named(known.unwrap_or(UNKNOWN))
            }
        })
    }
}

#[derive(Deserialize)]
#[serde(rename = "TimeBase")]
pub(crate) struct StoredTimeBase {
    numerator: u32,
    denominator: u32,
}

impl From<StoredTimeBase> for TimeBase {
    fn from(stored: StoredTimeBase) -> Self {
        Self::new(stored.numerator, stored.denominator)
    }
}

#[derive(Deserialize)]
#[serde(rename = "Channels")]
pub(crate) struct StoredChannels {
    count: u16,
    speakers: Option<Speakers>,
}

impl From<StoredChannels> for Channels {
    fn from(stored: StoredChannels) -> Self {
        Self::with_mask(stored.count, stored.speakers.map_or(0, Speakers::mask))
    }
}

/// Without the error of the system that caused it, whose text is lost.
#[derive(Serialize, Deserialize)]
#[serde(rename = "Error")]
pub(crate) struct StoredError {
    kind: ErrorKind,
    message: String,
    offset: Option<u64>,
    time: Option<Duration>,
}

impl From<Error> for StoredError {
    fn from(error: Error) -> Self {
        Self {
            kind: error.kind(),
            message: error.message().to_owned(),
            offset: error.offset(),
            time: error.time(),
        }
    }
}

impl From<StoredError> for Error {
    fn from(stored: StoredError) -> Self {
        let error = Self::new(stored.kind, stored.message).or_at_time(stored.time);
        match stored.offset {
            Some(offset) => error.at_offset(offset),
            None => error,
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;

    #[test]
    fn stored_values_are_read_again() {
        for id in [
            CodecId::Wave(0x2001),
            CodecId::FourCc(*b"dtsc"),
            CodecId::Named("truehd"),
        ] {
            let text = serde_json::to_string(&id).unwrap();
            assert_eq!(serde_json::from_str::<CodecId>(&text).unwrap(), id);
        }
        for channels in [Channels::MONO, Channels::new(5), Channels::with_mask(6, 0x3f)] {
            let text = serde_json::to_string(&channels).unwrap();
            assert_eq!(serde_json::from_str::<Channels>(&text).unwrap(), channels);
        }
        let error = Error::damaged("wrong checksum", 7).at_time(Duration::from_millis(1500));
        let text = serde_json::to_string(&error).unwrap();
        let read: Error = serde_json::from_str(&text).unwrap();
        assert_eq!(read.to_string(), error.to_string());
        assert_eq!(read.kind(), error.kind());
    }

    #[test]
    fn senseless_values_do_no_harm() {
        let base: TimeBase = serde_json::from_str(r#"{"numerator":1,"denominator":0}"#).unwrap();
        assert_eq!(base, TimeBase::new(1, 1));
        let channels: Channels = serde_json::from_str(r#"{"count":6,"speakers":3}"#).unwrap();
        assert_eq!(channels, Channels::new(6));
        let id: CodecId = serde_json::from_str(r#"{"Named":"of a later version"}"#).unwrap();
        assert_eq!(id, CodecId::Named(UNKNOWN));
    }
}
