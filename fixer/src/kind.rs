use std::path::Path;

use clap::ValueEnum;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Audio,
    Image,
    Video,
}

const AUDIO: &[&str] = &[
    "flac", "wav", "wave", "mp3", "ogg", "oga", "opus", "aac", "ac3", "dts", "aif", "aiff", "ape", "wv", "mpc", "m4a",
    "wma", "amr", "caf", "w64", "au",
];
const IMAGE: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff", "qoi", "tga", "ico", "pnm", "ppm", "pgm", "pbm", "pfm",
    "hdr", "exr", "avif", "heic", "heif", "jxl", "jp2", "j2k", "psd", "dds", "svg",
];
const VIDEO: &[&str] = &[
    "mp4", "m4v", "mov", "3gp", "3g2", "mkv", "webm", "avi", "flv", "ts", "m2ts", "mts", "mpg", "mpeg", "vob", "wmv",
    "asf", "ogv", "ivf", "mxf", "dv", "h264", "264", "h265", "265", "hevc", "obu",
];

impl Kind {
    pub fn of_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
        let extension = extension.as_str();
        [(Self::Video, VIDEO), (Self::Audio, AUDIO), (Self::Image, IMAGE)]
            .into_iter()
            .find_map(|(kind, list)| list.contains(&extension).then_some(kind))
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Image => "image",
            Self::Video => "video",
        }
    }

    /// What `Health::units` counts.
    pub const fn unit(self) -> &'static str {
        match self {
            Self::Audio => "ms",
            Self::Image => "rows",
            Self::Video => "frames",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_decides() {
        assert_eq!(Kind::of_path(Path::new("a/B.MP4")), Some(Kind::Video));
        assert_eq!(Kind::of_path(Path::new("x.flac")), Some(Kind::Audio));
        assert_eq!(Kind::of_path(Path::new("x.Png")), Some(Kind::Image));
        assert_eq!(Kind::of_path(Path::new("x.txt")), None);
    }
}
