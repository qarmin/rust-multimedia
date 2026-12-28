//! What has to be learned from the coded stream.

use crate::media::VideoCodec;

/// Size of the picture from a sequence parameter set, zero when it cannot be read and `None` for any other unit. AV1 and
/// VP9 take a whole packet.
#[cfg(any(
    feature = "h264",
    feature = "hevc",
    feature = "av1",
    feature = "mpeg2",
    feature = "mpeg4",
    feature = "vc1",
    feature = "flv",
    feature = "mpegts",
    feature = "mpegps",
    feature = "mxf",
    feature = "ivf",
    feature = "repair"
))]
pub(crate) fn picture_size(codec: VideoCodec, unit: &[u8]) -> Option<(u32, u32)> {
    match codec {
        #[cfg(feature = "h264")]
        VideoCodec::H264 => super::h264::picture_size(unit),
        #[cfg(feature = "hevc")]
        VideoCodec::Hevc => super::hevc::picture_size(unit),
        #[cfg(feature = "av1")]
        VideoCodec::Av1 => super::av1::picture_size(unit),
        #[cfg(feature = "mpeg2")]
        VideoCodec::Mpeg1 | VideoCodec::Mpeg2 => super::mpeg2::picture_size(unit),
        #[cfg(feature = "mpeg4")]
        VideoCodec::Mpeg4Part2 => super::mpeg4::picture_size(unit),
        #[cfg(feature = "vc1")]
        VideoCodec::Vc1 => super::vc1::picture_size(unit),
        #[cfg(feature = "vp9")]
        VideoCodec::Vp9 => super::vp9::picture_size(unit),
        _ => {
            let _ = unit;
            None
        }
    }
}

/// Test for packets that start with a key frame, after which nothing before it matters but to the pictures that
/// [`leading_test`] recognizes. `None` for codecs whose
/// packets do not tell, or not without the parameter sets.
pub(crate) fn key_test(codec: VideoCodec) -> Option<fn(&[u8]) -> bool> {
    match codec {
        #[cfg(feature = "av1")]
        VideoCodec::Av1 => Some(super::av1::starts_with_key_frame),
        #[cfg(feature = "mjpeg")]
        VideoCodec::Mjpeg => Some(|_| true),
        #[cfg(feature = "mpeg2")]
        VideoCodec::Mpeg1 | VideoCodec::Mpeg2 => Some(super::mpeg2::starts_with_key_frame),
        #[cfg(feature = "mpeg4")]
        VideoCodec::Mpeg4Part2 => Some(super::mpeg4::starts_with_key_frame),
        #[cfg(feature = "h263")]
        VideoCodec::H263 => Some(super::mpeg4::starts_with_h263_key_frame),
        #[cfg(feature = "h263")]
        VideoCodec::Sorenson => Some(super::mpeg4::starts_with_sorenson_key_frame),
        #[cfg(feature = "msmpeg4")]
        VideoCodec::MsMpeg4V1 => Some(super::mpeg4::starts_with_microsoft_key_frame::<1>),
        #[cfg(feature = "msmpeg4")]
        VideoCodec::MsMpeg4V2 => Some(super::mpeg4::starts_with_microsoft_key_frame::<2>),
        #[cfg(feature = "msmpeg4")]
        VideoCodec::MsMpeg4V3 => Some(super::mpeg4::starts_with_microsoft_key_frame::<3>),
        #[cfg(feature = "msmpeg4")]
        VideoCodec::Wmv1 => Some(super::mpeg4::starts_with_microsoft_key_frame::<4>),
        #[cfg(feature = "msmpeg4")]
        VideoCodec::Wmv2 => Some(super::mpeg4::starts_with_microsoft_key_frame::<5>),
        #[cfg(feature = "vc1")]
        VideoCodec::Vc1 => Some(super::vc1::starts_with_key_frame),
        #[cfg(feature = "theora")]
        VideoCodec::Theora => Some(super::theora::starts_with_key_frame),
        #[cfg(feature = "theora")]
        VideoCodec::Vp3 => Some(super::theora::starts_with_vp3_key_frame),
        #[cfg(feature = "ffv1")]
        VideoCodec::Ffv1 => Some(super::ffv1::starts_with_key_frame),
        #[cfg(feature = "dv")]
        VideoCodec::Dv => Some(|_| true),
        #[cfg(feature = "dnxhd")]
        VideoCodec::Dnxhd => Some(|_| true),
        #[cfg(feature = "prores")]
        VideoCodec::Prores => Some(|_| true),
        #[cfg(feature = "vp8")]
        VideoCodec::Vp8 => Some(super::vp8::starts_with_key_frame),
        #[cfg(feature = "vp9")]
        VideoCodec::Vp9 => Some(super::vp9::starts_with_key_frame),
        _ => None,
    }
}

/// Test for packets of which no other depends and which, behind a key frame, need the references before it as well. A
/// decoder that starts with the key frame leaves them out. `None` for codecs whose key frames cut all ties.
pub(crate) fn leading_test(codec: VideoCodec) -> Option<fn(&[u8]) -> bool> {
    match codec {
        #[cfg(feature = "mpeg2")]
        VideoCodec::Mpeg1 | VideoCodec::Mpeg2 => Some(super::mpeg2::is_bidirectional),
        #[cfg(feature = "mpeg4")]
        VideoCodec::Mpeg4Part2 => Some(super::mpeg4::is_bidirectional),
        _ => None,
    }
}

/// Test for key packets whose leading pictures can do without the references before them.
#[cfg(feature = "edit")]
pub(crate) fn closed_group_test(codec: VideoCodec) -> Option<fn(&[u8]) -> bool> {
    match codec {
        #[cfg(feature = "mpeg2")]
        VideoCodec::Mpeg1 | VideoCodec::Mpeg2 => Some(super::mpeg2::begins_closed_group),
        _ => None,
    }
}

/// Test for packets that tell in their header that nothing of them is needed again. H.264 and HEVC tell it in every unit,
/// see [`Segmenter::is_disposable`](super::Segmenter::is_disposable).
pub(crate) fn disposable_test(codec: VideoCodec) -> Option<fn(&[u8]) -> bool> {
    match codec {
        #[cfg(feature = "vp8")]
        VideoCodec::Vp8 => Some(super::vp8::is_disposable),
        #[cfg(feature = "h263")]
        VideoCodec::Sorenson => Some(super::mpeg4::is_sorenson_disposable),
        _ => None,
    }
}

/// Takes off a bidirectional picture that is packed with the one it follows, `None` for codecs without such packets.
pub(crate) fn packed_picture_test(codec: VideoCodec) -> Option<fn(&[u8]) -> Option<&[u8]>> {
    match codec {
        #[cfg(feature = "mpeg4")]
        VideoCodec::Mpeg4Part2 => Some(super::mpeg4::without_packed_picture),
        _ => None,
    }
}

/// Takes away the note that such packets are in the stream, `None` when it is not there.
#[cfg(feature = "convert")]
pub(crate) fn without_packing_note(data: &[u8]) -> Option<Vec<u8>> {
    #[cfg(feature = "mpeg4")]
    return super::mpeg4::without_packing_note(data);
    #[cfg(not(feature = "mpeg4"))]
    {
        let _ = data;
        None
    }
}

/// Test for packets that come instead of a picture that was packed with an earlier one.
pub(crate) fn placeholder_test(codec: VideoCodec) -> Option<fn(&[u8]) -> bool> {
    match codec {
        #[cfg(feature = "mpeg4")]
        VideoCodec::Mpeg4Part2 => Some(super::mpeg4::is_placeholder),
        _ => None,
    }
}

/// Finds the settings that a packet repeats or changes in front of its picture. `None` for codecs that keep them
/// elsewhere.
pub(crate) fn header_finder(codec: VideoCodec) -> Option<fn(&[u8]) -> Option<&[u8]>> {
    match codec {
        #[cfg(feature = "mpeg2")]
        VideoCodec::Mpeg1 | VideoCodec::Mpeg2 => Some(super::mpeg2::headers),
        #[cfg(feature = "mpeg4")]
        VideoCodec::Mpeg4Part2 => Some(super::mpeg4::headers),
        #[cfg(feature = "vc1")]
        VideoCodec::Vc1 => Some(super::vc1::headers),
        _ => None,
    }
}
