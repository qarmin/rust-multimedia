//! What the coded pictures themselves tell: their codec, size and which of them are keys.

use super::descriptor::Mapping;
use crate::{
    codecs::parameters::{key_test, picture_size},
    containers::units::{START_CODE, UnitRole, role},
    format::codec_of_stream,
    media::VideoCodec,
};

/// H.264 whose settings are not in the stream, as cameras for AVC-Intra write it: readers have to know them.
const WITHOUT_SETTINGS: VideoCodec = VideoCodec::Other(*b"AVCI");

/// Units of a stream with start codes.
fn units(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    memchr::memmem::find_iter(data, START_CODE).filter_map(move |start| data.get(start + START_CODE.len()..))
}

/// The codec from the first element of a track, or what the label says about it.
pub(super) fn codec_of(mapping: Mapping, data: &[u8]) -> VideoCodec {
    const PRORES_AT: usize = 4;
    const PRORES: &[u8] = b"icpf";
    if data.get(PRORES_AT..).is_some_and(|rest| rest.starts_with(PRORES)) {
        return VideoCodec::Prores;
    }
    if mapping != Mapping::Stream {
        return mapping.codec();
    }
    match codec_of_stream(data) {
        Some(codec @ VideoCodec::H264) => {
            let has_settings = units(data)
                .map(|unit| role(codec, unit))
                .take_while(|role| !matches!(role, UnitRole::Slice { .. }))
                .any(|role| role == UnitRole::Leading { has_settings: true });
            if has_settings { codec } else { WITHOUT_SETTINGS }
        }
        Some(codec) => codec,
        None => mapping.codec(),
    }
}

/// Size of the pictures as the stream tells it.
pub(super) fn size_in(codec: VideoCodec, data: &[u8]) -> Option<(u32, u32)> {
    const PROBED_UNITS: usize = 16;
    let has_units = matches!(
        codec,
        VideoCodec::H264
            | VideoCodec::Hevc
            | VideoCodec::Mpeg1
            | VideoCodec::Mpeg2
            | VideoCodec::Mpeg4Part2
            | VideoCodec::Vc1
    );
    let mut sizes = units(data)
        .take(PROBED_UNITS)
        .filter_map(|unit| picture_size(codec, unit));
    sizes.find(|&(width, height)| has_units && width > 0 && height > 0)
}

/// Whether decoding can begin with this packet.
pub(super) fn is_key(codec: VideoCodec, data: &[u8]) -> bool {
    if let Some(is_key) = key_test(codec) {
        return is_key(data);
    }
    if !matches!(
        codec,
        VideoCodec::H264
            | VideoCodec::Hevc
            | VideoCodec::Mpeg1
            | VideoCodec::Mpeg2
            | VideoCodec::Mpeg4Part2
            | VideoCodec::Vc1
    ) {
        // everything else that studios use has no pictures that need others
        return true;
    }
    let slice = units(data).find_map(|unit| match role(codec, unit) {
        UnitRole::Slice { is_key, .. } => Some(is_key),
        _ => None,
    });
    slice.unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h264_without_settings_is_not_taken_for_damage() {
        let with_settings = [0, 0, 0, 1, 9, 0x10, 0, 0, 1, 0x67, 0x64, 0, 0x28, 0, 0, 1, 0x65, 0x88];
        assert_eq!(codec_of(Mapping::Stream, &with_settings), VideoCodec::H264);
        let without = [0, 0, 0, 1, 9, 0x10, 0, 0, 1, 0x65, 0x88];
        assert_eq!(codec_of(Mapping::Stream, &without), WITHOUT_SETTINGS);
        assert_eq!(codec_of(Mapping::Vc3, &[]), VideoCodec::Dnxhd);
    }
}
