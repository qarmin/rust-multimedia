//! What codecs are called: by people, by `ffprobe`, and by whoever types a name.

use std::{borrow::Cow, fmt, str::FromStr};

use crate::decoders::common::media::VideoCodec;

/// A name that nothing here goes by.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown {what} {name:?}")]
pub struct UnknownName {
    pub what: &'static str,
    pub name: String,
}

/// Whether two names are the same but for case and what stands between their parts: `H.264` and `h264`.
pub fn is_same_name(a: &str, b: &str) -> bool {
    let letters = |name: &'_ str| -> Vec<u8> {
        let letters = name.bytes().filter(u8::is_ascii_alphanumeric);
        letters.map(|letter| letter.to_ascii_lowercase()).collect()
    };
    letters(a) == letters(b)
}

impl VideoCodec {
    /// All that have a name, which is all but [`VideoCodec::Other`] and [`VideoCodec::Encrypted`].
    pub const ALL: [Self; 24] = [
        Self::H264,
        Self::Hevc,
        Self::Av1,
        Self::Vp8,
        Self::Vp9,
        Self::Mpeg1,
        Self::Mpeg2,
        Self::Mpeg4Part2,
        Self::H263,
        Self::Sorenson,
        Self::Mjpeg,
        Self::MsMpeg4V1,
        Self::MsMpeg4V2,
        Self::MsMpeg4V3,
        Self::Wmv1,
        Self::Wmv2,
        Self::Wmv3,
        Self::Vc1,
        Self::Vp3,
        Self::Theora,
        Self::Ffv1,
        Self::Prores,
        Self::Dnxhd,
        Self::Dv,
    ];

    /// The readable name, the short one of `ffprobe`, and others in use.
    const fn names(self) -> Option<(&'static str, &'static str, &'static [&'static str])> {
        Some(match self {
            Self::H264 => (
                "H.264",
                "h264",
                &["avc", "avc1", "avc3", "x264", "MPEG-4 AVC", "MPEG-4 Part 10"],
            ),
            Self::Hevc => ("HEVC", "hevc", &["h265", "hvc1", "hev1", "x265"]),
            Self::Av1 => ("AV1", "av1", &["av01"]),
            Self::Vp8 => ("VP8", "vp8", &["vp80"]),
            Self::Vp9 => ("VP9", "vp9", &["vp90", "vp09"]),
            Self::Mpeg1 => ("MPEG-1", "mpeg1video", &[]),
            Self::Mpeg2 => ("MPEG-2", "mpeg2video", &["h262"]),
            Self::Mpeg4Part2 => ("MPEG-4 Part 2", "mpeg4", &["mp4v", "xvid", "divx"]),
            Self::H263 => ("H.263", "h263", &[]),
            Self::Sorenson => ("Sorenson H.263", "flv1", &["sorenson"]),
            Self::Mjpeg => ("Motion JPEG", "mjpeg", &["jpeg", "mjpg"]),
            Self::MsMpeg4V1 => ("MS-MPEG-4 v1", "msmpeg4v1", &["mpg4"]),
            Self::MsMpeg4V2 => ("MS-MPEG-4 v2", "msmpeg4v2", &["mp42"]),
            Self::MsMpeg4V3 => ("MS-MPEG-4 v3", "msmpeg4v3", &["mp43", "div3", "msmpeg4"]),
            Self::Wmv1 => ("WMV 7", "wmv1", &[]),
            Self::Wmv2 => ("WMV 8", "wmv2", &[]),
            Self::Wmv3 => ("WMV 9", "wmv3", &[]),
            Self::Vc1 => ("VC-1", "vc1", &["wvc1"]),
            Self::Vp3 => ("VP3", "vp3", &["vp31"]),
            Self::Theora => ("Theora", "theora", &[]),
            Self::Ffv1 => ("FFV1", "ffv1", &[]),
            Self::Prores => ("ProRes", "prores", &["Apple ProRes"]),
            Self::Dnxhd => ("DNxHD", "dnxhd", &["dnxhr", "vc3"]),
            Self::Dv => ("DV", "dvvideo", &["dvcpro", "dvsd"]),
            Self::Other(_) | Self::Encrypted(_) => return None,
        })
    }

    /// The name that `ffprobe` prints, also for a codec that is encrypted; the identifier of the container for one that this
    /// library does not know.
    pub fn short_name(self) -> Cow<'static, str> {
        match (self.names(), self) {
            (Some((_, short, _)), _) => Cow::Borrowed(short),
            (None, Self::Other(id)) => Cow::Owned(id.trim_ascii_end().escape_ascii().to_string()),
            (None, Self::Encrypted(id)) => Self::of_identifier(id).short_name(),
            (None, _) => Cow::Borrowed(""),
        }
    }

    /// The codec that goes by such an identifier. It is never [`Encrypted`](Self::Encrypted).
    fn of_identifier(id: [u8; 4]) -> Self {
        let name = std::str::from_utf8(&id).unwrap_or_default();
        name.parse().unwrap_or(Self::Other(id))
    }
}

/// The name to show to people.
impl fmt::Display for VideoCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.names(), self) {
            (Some((readable, ..)), _) => f.pad(readable),
            (None, Self::Encrypted(id)) => f.pad(&format!("encrypted {}", Self::of_identifier(*id))),
            (None, _) => f.pad(&self.short_name()),
        }
    }
}

/// Takes the names of `Display` and [`VideoCodec::short_name`] and other usual ones, such as `h265` and `avc`, in any
/// case.
impl FromStr for VideoCodec {
    type Err = UnknownName;

    fn from_str(name: &str) -> Result<Self, UnknownName> {
        let is_called = |codec: &Self| {
            codec.names().is_some_and(|(readable, short, others)| {
                let mut names = [readable, short].into_iter().chain(others.iter().copied());
                names.any(|known| is_same_name(known, name))
            })
        };
        Self::ALL.into_iter().find(is_called).ok_or_else(|| UnknownName {
            what: "video codec",
            name: name.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_leads_back_to_its_codec() {
        for codec in VideoCodec::ALL {
            let (readable, short, others) = codec.names().unwrap();
            for name in [readable, short].iter().chain(others) {
                assert_eq!(name.parse(), Ok(codec), "{name}");
                assert_eq!(name.to_uppercase().parse(), Ok(codec), "{name}");
            }
        }
        assert_eq!("H.265".parse(), Ok(VideoCodec::Hevc));
        "".parse::<VideoCodec>().unwrap_err();
        "aac".parse::<VideoCodec>().unwrap_err();
    }

    #[test]
    fn unknown_codecs_show_their_identifier() {
        let codec = VideoCodec::Other(*b"SVQ\x01");
        assert_eq!(
            (codec.to_string().as_str(), &*codec.short_name()),
            ("SVQ\\x01", "SVQ\\x01")
        );
        let encrypted = VideoCodec::Encrypted(*b"hvc1");
        assert_eq!(
            (encrypted.to_string().as_str(), &*encrypted.short_name()),
            ("encrypted HEVC", "hevc")
        );
        assert_eq!(VideoCodec::Encrypted(*b"SVQ3").to_string(), "encrypted SVQ3");
        assert_eq!(VideoCodec::Mpeg2.short_name(), "mpeg2video");
        assert_eq!(VideoCodec::H264.to_string(), "H.264");
    }
}
