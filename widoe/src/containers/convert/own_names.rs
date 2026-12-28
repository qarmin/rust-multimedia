//! Codecs that Matroska stores by the names that other containers have for them.

use std::borrow::Cow;

use crate::{
    containers::rewrite::BoxedRewrite,
    media::{Track, VideoCodec},
};

/// Matroska keeps such tracks as AVI files would, even their times are those of decoding.
pub(super) const VFW_ID: &str = "V_MS/VFW/FOURCC";
const PRORES_ID: &str = "V_PRORES";

/// Of `BITMAPINFOHEADER`.
const COMPRESSION_AT: usize = 16;
/// Size and name.
const ATOM_HEADER: usize = 8;

/// `BITMAPINFOHEADER` of pictures with 8 bits for each of three colours, which are stored as this codec.
fn bitmap_info(name: [u8; 4], (width, height): (u32, u32)) -> Vec<u8> {
    const HEADER_SIZE: u32 = 40;
    const PLANES: u16 = 1;
    const BITS: u16 = 24;
    const RESOLUTION_AND_PALETTE: [u8; 16] = [0; 16];
    let picture_size = width.saturating_mul(height).saturating_mul(u32::from(BITS) / 8);
    let mut header = Vec::with_capacity(HEADER_SIZE as usize);
    for value in [HEADER_SIZE, width, height] {
        header.extend(value.to_le_bytes());
    }
    header.extend(PLANES.to_le_bytes());
    header.extend(BITS.to_le_bytes());
    header.extend(name);
    header.extend(picture_size.to_le_bytes());
    header.extend(RESOLUTION_AND_PALETTE);
    header
}

const PRORES_NAMES: [[u8; 4]; 6] = [*b"apco", *b"apcs", *b"apcn", *b"apch", *b"ap4h", *b"ap4x"];
const PRORES_ATOM: [u8; 4] = *b"icpf";

/// How MP4 names the codec of a video that has no encoder here, from its old container or its first picture.
pub(super) fn sample_name(
    demuxer: &BoxedRewrite<'_>,
    track: &Track,
    codec: VideoCodec,
    picture: &[u8],
) -> Option<[u8; 4]> {
    match codec {
        VideoCodec::Prores => {
            let format = demuxer.stream_format(track.id);
            let config = track.codec_config.as_slice();
            let named = [
                demuxer.sample_name(track.id),
                format.as_deref().and_then(|format| name_at(format, COMPRESSION_AT)),
                name_at(config, 0),
                name_at(config, size_of::<u32>()),
            ];
            let named = named.into_iter().flatten().find(|name| PRORES_NAMES.contains(name));
            named.or_else(|| prores_name(picture))
        }
        VideoCodec::Dnxhd => dnxhd_name(picture),
        VideoCodec::Dv => dv_names(picture, track.video()?.height).map(|names| names.quick_time),
        VideoCodec::H263 => Some(*b"s263"),
        _ => None,
    }
}

fn name_at(bytes: &[u8], at: usize) -> Option<[u8; 4]> {
    bytes.get(at..)?.first_chunk().copied()
}

/// SMPTE RDD 36 section 5.1.1: a picture tells nothing of its profile but the samples of chroma.
fn prores_name(picture: &[u8]) -> Option<[u8; 4]> {
    const CHROMA_AT: usize = 12;
    const HALF: u8 = 2;
    const FULL: u8 = 3;
    let header = match name_at(picture, size_of::<u32>()) {
        Some(PRORES_ATOM) => picture.get(ATOM_HEADER..)?,
        _ => picture,
    };
    match header.get(CHROMA_AT)? >> 6 {
        HALF => Some(*b"apcn"),
        FULL => Some(*b"ap4h"),
        _ => None,
    }
}

/// SMPTE ST 2019-1: pictures of any size have the compression IDs from 1270 on.
fn dnxhd_name(picture: &[u8]) -> Option<[u8; 4]> {
    const COMPRESSION_ID_AT: usize = 40;
    const FIRST_OF_ANY_SIZE: u32 = 1270;
    let id = u32::from_be_bytes(name_at(picture, COMPRESSION_ID_AT)?);
    Some(if id < FIRST_OF_ANY_SIZE { *b"AVdn" } else { *b"AVdh" })
}

#[derive(Debug, PartialEq, Eq)]
struct DvNames {
    quick_time: [u8; 4],
    windows: [u8; 4],
}

const fn dv(quick_time: [u8; 4], windows: [u8; 4]) -> DvNames {
    DvNames { quick_time, windows }
}

const DV_NAMES: [DvNames; 9] = [
    dv(*b"dvc ", *b"dvsd"),
    dv(*b"dvcp", *b"dvsd"),
    dv(*b"dvpp", *b"dv25"),
    dv(*b"dv5n", *b"dv50"),
    dv(*b"dv5p", *b"dv50"),
    dv(*b"dvhp", *b"dvh1"),
    dv(*b"dvhq", *b"dvh1"),
    dv(*b"dvh6", *b"dvh1"),
    dv(*b"dvh5", *b"dvh1"),
];

/// SMPTE ST 314 section 4.3.1: frames of one kind have the same size, and the header tells home video of 50 fields from
/// that of studios.
fn dv_names(picture: &[u8], height: u32) -> Option<&'static DvNames> {
    const APPLICATION_AT: usize = 4;
    const APPLICATION: u8 = 7;
    const HOME: u8 = 0;
    let [of_60, home_of_50, studio_of_50, better_of_60, better_of_50, high @ ..] = &DV_NAMES;
    let [of_720_and_60, of_720_and_50, of_1080_and_60, of_1080_and_50] = high;
    match (height, picture.len()) {
        (480, 120_000) => Some(of_60),
        (576, 144_000) => Some(if picture.get(APPLICATION_AT)? & APPLICATION == HOME {
            home_of_50
        } else {
            studio_of_50
        }),
        (480, 240_000) => Some(better_of_60),
        (576, 288_000) => Some(better_of_50),
        (720, 240_000) => Some(of_720_and_60),
        (720, 288_000) => Some(of_720_and_50),
        (1080, 480_000) => Some(of_1080_and_60),
        (1080, 576_000) => Some(of_1080_and_50),
        _ => None,
    }
}

/// The boxes that MP4 needs next to the name.
pub(super) fn mp4_settings(codec: VideoCodec, (width, height): (u32, u32)) -> Vec<u8> {
    if codec != VideoCodec::H263 {
        return Vec::new();
    }
    /// The lowest level of ITU-T H.263 annex X for pictures of a size, at the usual rates.
    const LEVELS: [(u32, u32, u8); 3] = [(176, 144, 10), (352, 288, 30), (720, 288, 60)];
    const HIGHEST_LEVEL: u8 = 70;
    const SIZE: u8 = 15;
    const BASELINE: u8 = 0;
    let level = LEVELS
        .iter()
        .find(|&&(most_wide, most_high, _)| width <= most_wide && height <= most_high);
    let level = level.map_or(HIGHEST_LEVEL, |&(.., level)| level);
    // 3GPP TS 26.244 section 6.8: who made it, version of the decoder, level, profile
    let mut settings = vec![0, 0, 0, SIZE];
    settings.extend(b"d263");
    settings.extend([0, 0, 0, 0, 0, level, BASELINE]);
    settings
}

/// Codec ID and private data for codecs that only Matroska takes, by the names that the old container has for them.
pub(super) fn matroska_settings(
    demuxer: &BoxedRewrite<'_>,
    track: u32,
    codec: VideoCodec,
    name: Option<[u8; 4]>,
    size: (u32, u32),
) -> Option<(&'static str, Vec<u8>)> {
    if codec == VideoCodec::Prores {
        return Some((PRORES_ID, name?.to_vec()));
    }
    // AVI has another description where the sound lies inside of the frames
    if let (VideoCodec::Dv, Some(name)) = (codec, name) {
        let names = DV_NAMES.iter().find(|names| names.quick_time == name)?;
        return Some((VFW_ID, bitmap_info(names.windows, size)));
    }
    if let Some(format) = demuxer.stream_format(track) {
        return Some((VFW_ID, format));
    }
    Some(match codec {
        VideoCodec::Dnxhd => (VFW_ID, bitmap_info(name?, size)),
        VideoCodec::H263 => (VFW_ID, bitmap_info(*b"H263", size)),
        VideoCodec::Sorenson => (VFW_ID, bitmap_info(*b"FLV1", size)),
        _ => return None,
    })
}

/// A frame of `ProRes` with its size and name in front, as MP4 has it.
pub(super) fn with_atom(data: Cow<'_, [u8]>) -> Cow<'_, [u8]> {
    if name_at(&data, size_of::<u32>()) == Some(PRORES_ATOM) {
        return data;
    }
    let Ok(size) = u32::try_from(data.len() + ATOM_HEADER) else {
        return data;
    };
    Cow::Owned([&size.to_be_bytes()[..], &PRORES_ATOM, &data].concat())
}

/// A frame of `ProRes` without what `QuickTime` puts in front of it and behind it.
pub(super) fn without_atom(data: Cow<'_, [u8]>) -> Cow<'_, [u8]> {
    let Some(&[s3, s2, s1, s0, b'i', b'c', b'p', b'f']) = data.first_chunk::<ATOM_HEADER>() else {
        return data;
    };
    let size = u32::from_be_bytes([s3, s2, s1, s0]) as usize;
    let end = if (ATOM_HEADER..=data.len()).contains(&size) {
        size
    } else {
        data.len()
    };
    match data {
        Cow::Borrowed(data) => Cow::Borrowed(data.get(ATOM_HEADER..end).unwrap_or(data)),
        Cow::Owned(mut data) => {
            data.truncate(end);
            data.drain(..ATOM_HEADER);
            Cow::Owned(data)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_of_prores_lose_their_atom() {
        let frame = b"\0\0\0\x0Aicpfab\0\0";
        assert_eq!(*without_atom(Cow::Borrowed(frame)), *b"ab");
        assert_eq!(*without_atom(Cow::Owned(frame.to_vec())), *b"ab");
        // a size that lies
        assert_eq!(*without_atom(Cow::Borrowed(b"\0\0\x01\0icpfab")), *b"ab");
        assert_eq!(*without_atom(Cow::Borrowed(b"\0\x94\0\0apl0")), *b"\0\x94\0\0apl0");
        assert_eq!(*with_atom(Cow::Borrowed(b"ab")), frame[..10]);
        assert_eq!(*with_atom(Cow::Borrowed(frame)), *frame);
    }

    #[test]
    fn pictures_tell_their_name() {
        let mut prores = [0; 20];
        prores[12] = 0x84;
        assert_eq!(prores_name(&prores), Some(*b"apcn"));
        assert_eq!(prores_name(&with_atom(Cow::Borrowed(&prores))), Some(*b"apcn"));
        prores[12] = 0xC4;
        assert_eq!(prores_name(&prores), Some(*b"ap4h"));
        let of_id = |id: u32| dnxhd_name(&[&[0; 40][..], &id.to_be_bytes()].concat());
        assert_eq!((of_id(1253), of_id(1274)), (Some(*b"AVdn"), Some(*b"AVdh")));
        assert_eq!(dnxhd_name(&[0; 40]), None);
    }

    #[test]
    fn kinds_of_dv_have_names() {
        let mut frame = vec![0; 144_000];
        let named = |frame: &[u8], height| dv_names(frame, height).map(|names| names.quick_time);
        assert_eq!(named(&frame, 576), Some(*b"dvcp"));
        frame[4] = 1;
        assert_eq!(named(&frame, 576), Some(*b"dvpp"));
        assert_eq!(named(&frame[..120_000], 480), Some(*b"dvc "));
        assert_eq!(named(&frame[..100], 480), None);
        assert_eq!(named(&vec![0; 240_000], 720), Some(*b"dvhp"));
    }

    #[test]
    fn headers_of_video_for_windows() {
        let header = bitmap_info(*b"H263", (176, 144));
        assert_eq!(header.len(), 40);
        assert_eq!(header[..12], [40, 0, 0, 0, 176, 0, 0, 0, 144, 0, 0, 0]);
        assert_eq!(header[12..24], *b"\x01\0\x18\0H263\0\x29\x01\0");
        assert_eq!(header[24..], [0; 16]);
    }
}
