//! What samples of MP4 files look like, to notice an index that leads to the wrong places. Nothing here says that a sample is healthy.

#[cfg(feature = "av1")]
use super::av1::Unit;
use crate::media::{TimeBase, VideoCodec};

/// The bytes that samples of a codec may begin with, empty when their form says too little.
pub(crate) const fn first_bytes(codec: VideoCodec) -> &'static [u8] {
    match codec {
        // the length in front of the first unit or of the frame starts with a zero, since they are shorter than 16 MB; so do all start codes
        VideoCodec::H264
        | VideoCodec::Hevc
        | VideoCodec::Mpeg1
        | VideoCodec::Mpeg2
        | VideoCodec::Mpeg4Part2
        | VideoCodec::H263
        | VideoCodec::Prores
        | VideoCodec::Dnxhd => &[0],
        VideoCodec::Mjpeg => &[0xFF],
        // units with a size: the header of the sequence, that of a frame, and a whole frame
        #[cfg(feature = "av1")]
        VideoCodec::Av1 => &[0x0A, 0x1A, 0x32],
        _ => &[],
    }
}

/// Whether the data begins as a sample of the codec does, or for AV1 consists of whole units.
pub(crate) fn has_right_form(codec: VideoCodec, data: &[u8]) -> bool {
    const SMALLEST_DNXHD_HEADER: u16 = 0x280;
    match codec {
        #[cfg(feature = "av1")]
        VideoCodec::Av1 => consists_of_units(data),
        VideoCodec::Mjpeg => data.starts_with(&[0xFF, 0xD8, 0xFF]),
        // a picture or a header in front of it, not one of its slices
        VideoCodec::Mpeg1 | VideoCodec::Mpeg2 => matches!(data, [0, 0, 1, 0 | 0xB2 | 0xB3 | 0xB8, ..]),
        VideoCodec::Mpeg4Part2 => matches!(data, [0, 0, 1, 0..=0x2F | 0xB0..=0xB6, ..]),
        // 22 bits
        VideoCodec::H263 => matches!(data, [0, 0, 0x80..=0x83, ..]),
        VideoCodec::Prores => {
            let size = data.first_chunk().map(|size| u32::from_be_bytes(*size) as usize);
            let has_name = data.get(4..).is_some_and(|rest| rest.starts_with(b"icpf"));
            has_name && size.is_some_and(|size| size <= data.len())
        }
        VideoCodec::Dnxhd => match *data {
            [0, 0, high, low, 1..=3, ..] => u16::from_be_bytes([high, low]) >= SMALLEST_DNXHD_HEADER,
            _ => false,
        },
        VideoCodec::Dv => dv_frame_time(data).is_some(),
        _ => false,
    }
}

/// Of DV with 25 million bits a second, whose frames all have one of two sizes. `None` for anything else.
pub(crate) fn dv_frame_time(data: &[u8]) -> Option<TimeBase> {
    /// Block of the header, of the first sequence.
    const START: [u8; 3] = [0x1F, 0x07, 0];
    const OF_60_FIELDS: usize = 120_000;
    const OF_50_FIELDS: usize = 144_000;
    match data.len() {
        _ if !data.starts_with(&START) => None,
        OF_60_FIELDS => Some(TimeBase::new(1001, 30_000)),
        OF_50_FIELDS => Some(TimeBase::new(1, 25)),
        _ => None,
    }
}

/// Units of known kinds that fill the data exactly. Only the last of several may leave out its size.
#[cfg(feature = "av1")]
fn consists_of_units(data: &[u8]) -> bool {
    const PADDING: u8 = 15;
    let mut rest = data;
    while !rest.is_empty() {
        let unit = Unit::first(rest)
            .filter(|unit| (unit.has_size || rest.len() < data.len()) && matches!(unit.kind, 1..=8 | PADDING));
        let Some(unit) = unit else {
            return false;
        };
        rest = rest.get(unit.end..).unwrap_or_default();
    }
    !data.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_are_known_by_their_beginning() {
        let whole: [(VideoCodec, &[u8]); 6] = [
            (VideoCodec::Mjpeg, &[0xFF, 0xD8, 0xFF, 0xE0]),
            (VideoCodec::Mpeg2, &[0, 0, 1, 0xB3]),
            (VideoCodec::Mpeg4Part2, &[0, 0, 1, 0xB6]),
            (VideoCodec::H263, &[0, 0, 0x80, 2]),
            (VideoCodec::Prores, b"\0\0\0\x09icpf\0"),
            (VideoCodec::Dnxhd, &[0, 0, 2, 0x80, 3, 1]),
        ];
        for (codec, data) in whole {
            assert!(has_right_form(codec, data), "{codec}");
            assert!(!has_right_form(codec, &data[1..]), "{codec}");
            assert!(first_bytes(codec).contains(&data[0]), "{codec}");
        }
        // a slice, and a frame that is cut
        assert!(!has_right_form(VideoCodec::Mpeg2, &[0, 0, 1, 1]));
        assert!(!has_right_form(VideoCodec::Prores, b"\0\0\0\x0Aicpf\0"));
        assert!(!has_right_form(VideoCodec::Vp9, &[0x82, 0x49, 0x83, 0x42]));
    }

    #[cfg(feature = "av1")]
    #[test]
    fn units_have_to_fill_a_sample() {
        let data = [0x0A, 2, 7, 7, 0x32, 1, 7];
        assert!(has_right_form(VideoCodec::Av1, &data));
        assert!(!has_right_form(VideoCodec::Av1, &data[..6]));
        assert!(has_right_form(VideoCodec::Av1, &[0x0A, 1, 7, 0x30, 7]));
        assert!(!has_right_form(VideoCodec::Av1, &[]));
        // reaches to the end, wherever that is
        assert!(!has_right_form(VideoCodec::Av1, &[0x30, 7, 7]));
    }
}
