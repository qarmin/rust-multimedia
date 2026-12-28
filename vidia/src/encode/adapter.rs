//! Puts the encoders behind the types of this library: `media::Frame` in, `VideoCodec` out.

use crate::{
    encoders::common,
    error::Error,
    format::ContainerFormat,
    media::{Chroma, VideoCodec},
};

pub(super) fn error(error: common::Error) -> Error {
    match error {
        common::Error::Unsupported(what) => Error::Unsupported(what),
    }
}

const CODECS: [(VideoCodec, common::Codec); 9] = [
    (VideoCodec::H264, common::Codec::H264),
    (VideoCodec::Hevc, common::Codec::Hevc),
    (VideoCodec::Av1, common::Codec::Av1),
    (VideoCodec::Vp8, common::Codec::Vp8),
    (VideoCodec::Vp9, common::Codec::Vp9),
    (VideoCodec::Mjpeg, common::Codec::Mjpeg),
    (VideoCodec::Mpeg4Part2, common::Codec::Mpeg4),
    (VideoCodec::Mpeg2, common::Codec::Mpeg2),
    (VideoCodec::Ffv1, common::Codec::Ffv1),
];

pub(super) fn codec_of(codec: VideoCodec) -> Option<common::Codec> {
    CODECS
        .iter()
        .find(|(known, _)| *known == codec)
        .map(|&(_, codec)| codec)
}

pub(super) const fn format_of(container: common::Container) -> ContainerFormat {
    match container {
        common::Container::Mp4 => ContainerFormat::Mp4,
        common::Container::Matroska => ContainerFormat::Matroska,
        common::Container::Avi => ContainerFormat::Avi,
        common::Container::Ivf => ContainerFormat::Ivf,
    }
}

pub(super) const fn chroma_of(sampling: common::Sampling) -> Chroma {
    match sampling {
        common::Sampling::Yuv420 => Chroma::Yuv420,
        common::Sampling::Yuv422 => Chroma::Yuv422,
        common::Sampling::Yuv444 => Chroma::Yuv444,
    }
}

/// The one with the least chroma that has a place for all of a picture.
pub(crate) const fn sampling_of(chroma: Chroma) -> common::Sampling {
    match chroma {
        Chroma::Monochrome | Chroma::Yuv420 | Chroma::Yuv410 => common::Sampling::Yuv420,
        Chroma::Yuv422 | Chroma::Yuv411 => common::Sampling::Yuv422,
        Chroma::Yuv440 | Chroma::Yuv444 => common::Sampling::Yuv444,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_call_everything_the_same() {
        assert_eq!(CODECS.len(), common::Codec::ALL.len());
        for (codec, inner) in CODECS {
            assert_eq!(codec.to_string(), inner.to_string());
            for &container in common::EncoderInfo::of(inner).containers {
                assert_eq!(format_of(container).to_string(), container.to_string());
            }
        }
        for sampling in common::Sampling::ALL {
            assert_eq!(sampling_of(chroma_of(sampling)), sampling);
        }
    }
}
