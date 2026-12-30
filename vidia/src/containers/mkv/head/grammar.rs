//! What may stand in front of the clusters, by RFC 8794 and RFC 9559.

use super::super::element::id;

/// How often an element stands in its parent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Count {
    Once,
    AtMostOnce,
    Any,
}

use Count::{Any, AtMostOnce, Once};

pub(super) const DOC_TYPE: u32 = 0x4282;
pub(super) const DOC_VERSION: u32 = 0x4287;
pub(super) const DOC_READ_VERSION: u32 = 0x4285;
pub(super) const READ_VERSION: u32 = 0x42F7;
pub(super) const MAX_ID_LENGTH: u32 = 0x42F2;
pub(super) const MAX_SIZE_LENGTH: u32 = 0x42F3;
const TRACK_OPERATION: u32 = 0xE2;

const EBML: [(u32, Count); 8] = [
    (0x4286, AtMostOnce),
    (READ_VERSION, AtMostOnce),
    (MAX_ID_LENGTH, AtMostOnce),
    (MAX_SIZE_LENGTH, AtMostOnce),
    (DOC_TYPE, Once),
    (DOC_VERSION, AtMostOnce),
    (DOC_READ_VERSION, AtMostOnce),
    (0x4281, Any),
];
const SEEK_HEAD: [(u32, Count); 1] = [(id::SEEK, Any)];
const SEEK: [(u32, Count); 2] = [(id::SEEK_ID, Once), (id::SEEK_POSITION, Once)];
const INFO: [(u32, Count); 14] = [
    (0x73A4, AtMostOnce),
    (0x7384, AtMostOnce),
    (0x3C_B923, AtMostOnce),
    (0x3C_83AB, AtMostOnce),
    (0x3E_B923, AtMostOnce),
    (0x3E_83BB, AtMostOnce),
    (0x4444, Any),
    (0x6924, Any),
    (id::TIMESTAMP_SCALE, AtMostOnce),
    (id::DURATION, AtMostOnce),
    (0x4461, AtMostOnce),
    (0x7BA9, AtMostOnce),
    (0x4D80, AtMostOnce),
    (0x5741, AtMostOnce),
];
const TRACKS: [(u32, Count); 1] = [(id::TRACK_ENTRY, Any)];
const TRACK_ENTRY: [(u32, Count); 43] = [
    (id::TRACK_NUMBER, Once),
    (0x73C5, AtMostOnce),
    (id::TRACK_TYPE, Once),
    (0xB9, AtMostOnce),
    (0x88, AtMostOnce),
    (0x55AA, AtMostOnce),
    (0x55AB, AtMostOnce),
    (0x55AC, AtMostOnce),
    (0x55AD, AtMostOnce),
    (0x55AE, AtMostOnce),
    (0x55AF, AtMostOnce),
    (0x9C, AtMostOnce),
    (0x6DE7, AtMostOnce),
    (0x6DF8, AtMostOnce),
    (id::DEFAULT_DURATION, AtMostOnce),
    (0x23_4E7A, AtMostOnce),
    (0x23_314F, AtMostOnce),
    (0x537F, AtMostOnce),
    (0x55EE, AtMostOnce),
    (0x41E4, Any),
    (0x536E, AtMostOnce),
    (0x22_B59C, AtMostOnce),
    (0x22_B59D, AtMostOnce),
    (id::CODEC_ID, Once),
    (id::CODEC_PRIVATE, AtMostOnce),
    (0x25_8688, AtMostOnce),
    (0x7446, AtMostOnce),
    (0x3A_9697, AtMostOnce),
    (0x3B_4040, Any),
    (0x26_B240, Any),
    (0xAA, AtMostOnce),
    (0x6FAB, Any),
    (id::CODEC_DELAY, AtMostOnce),
    (0x56BB, AtMostOnce),
    (0x6624, Any),
    (id::VIDEO, AtMostOnce),
    (id::AUDIO, AtMostOnce),
    (TRACK_OPERATION, AtMostOnce),
    (0xC0, AtMostOnce),
    (0xC1, AtMostOnce),
    (0xC6, AtMostOnce),
    (0xC7, AtMostOnce),
    (id::CONTENT_ENCODINGS, AtMostOnce),
];
const VIDEO: [(u32, Count); 20] = [
    (id::FLAG_INTERLACED, AtMostOnce),
    (id::FIELD_ORDER, AtMostOnce),
    (0x53B8, AtMostOnce),
    (0x53C0, AtMostOnce),
    (0x53B9, AtMostOnce),
    (id::PIXEL_WIDTH, Once),
    (id::PIXEL_HEIGHT, Once),
    (id::CROP_BOTTOM, AtMostOnce),
    (id::CROP_TOP, AtMostOnce),
    (id::CROP_LEFT, AtMostOnce),
    (id::CROP_RIGHT, AtMostOnce),
    (id::DISPLAY_WIDTH, AtMostOnce),
    (id::DISPLAY_HEIGHT, AtMostOnce),
    (id::DISPLAY_UNIT, AtMostOnce),
    (0x54B3, AtMostOnce),
    (0x2E_B524, AtMostOnce),
    (0x2F_B523, AtMostOnce),
    (0x23_83E3, AtMostOnce),
    (id::COLOUR, AtMostOnce),
    (id::PROJECTION, AtMostOnce),
];
const AUDIO: [(u32, Count); 6] = [
    (id::SAMPLING_FREQUENCY, AtMostOnce),
    (0x78B5, AtMostOnce),
    (id::CHANNELS, AtMostOnce),
    (0x7D7B, AtMostOnce),
    (0x6264, AtMostOnce),
    (0x52F1, AtMostOnce),
];
const SEGMENT: [(u32, Count); 8] = [
    (id::SEEK_HEAD, Any),
    (id::INFO, AtMostOnce),
    (id::TRACKS, AtMostOnce),
    (id::CHAPTERS, AtMostOnce),
    (id::ATTACHMENTS, AtMostOnce),
    (id::TAGS, Any),
    (id::CUES, AtMostOnce),
    (id::CLUSTER, Any),
];
const FILE: [(u32, Count); 2] = [(id::EBML, Once), (id::SEGMENT, Once)];

/// The elements that belong into another one. `None` when nothing is said about its content.
pub(super) const fn children(parent: Option<u32>) -> Option<&'static [(u32, Count)]> {
    let Some(parent) = parent else {
        return Some(&FILE);
    };
    Some(match parent {
        id::EBML => &EBML,
        id::SEGMENT => &SEGMENT,
        id::SEEK_HEAD => &SEEK_HEAD,
        id::SEEK => &SEEK,
        id::INFO => &INFO,
        id::TRACKS => &TRACKS,
        id::TRACK_ENTRY => &TRACK_ENTRY,
        id::VIDEO => &VIDEO,
        id::AUDIO => &AUDIO,
        _ => return None,
    })
}

/// Names of codecs that are common enough to recognize one with a wrong letter.
pub(super) const CODECS: [&[u8]; 49] = [
    b"V_MPEG4/ISO/AVC",
    b"V_MPEGH/ISO/HEVC",
    b"V_AV1",
    b"V_AV2",
    b"V_VP6",
    b"V_VP7",
    b"V_VP8",
    b"V_VP9",
    b"V_MPEG1",
    b"V_MPEG2",
    b"V_MPEG4/ISO/SP",
    b"V_MPEG4/ISO/ASP",
    b"V_MPEG4/ISO/AP",
    b"V_MPEG4/MS/V1",
    b"V_MPEG4/MS/V2",
    b"V_MPEG4/MS/V3",
    b"V_FFV1",
    b"V_CAVS",
    b"V_AVS2",
    b"V_PRORES",
    b"V_THEORA",
    b"V_MJPEG",
    b"V_MS/VFW/FOURCC",
    b"V_QUICKTIME",
    b"V_UNCOMPRESSED",
    b"A_AAC",
    b"A_AAC/MPEG2/LC",
    b"A_AAC/MPEG4/LC",
    b"A_AAC/MPEG4/LC/SBR",
    b"A_AC3",
    b"A_EAC3",
    b"A_DTS",
    b"A_FLAC",
    b"A_OPUS",
    b"A_VORBIS",
    b"A_MPEG/L1",
    b"A_MPEG/L2",
    b"A_MPEG/L3",
    b"A_PCM/INT/LIT",
    b"A_PCM/INT/BIG",
    b"A_PCM/FLOAT/IEEE",
    b"A_ALAC",
    b"A_TRUEHD",
    b"A_MS/ACM",
    b"S_TEXT/UTF8",
    b"S_TEXT/ASS",
    b"S_TEXT/WEBVTT",
    b"S_HDMV/PGS",
    b"S_VOBSUB",
];
