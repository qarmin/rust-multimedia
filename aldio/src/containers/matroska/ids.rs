//! Identifiers of elements, see RFC 9559.

pub(crate) const EBML: u32 = 0x1a45_dfa3;
pub(crate) const EBML_VERSION: u32 = 0x4286;
pub(crate) const EBML_READ_VERSION: u32 = 0x42f7;
pub(crate) const EBML_MAX_ID_BYTES: u32 = 0x42f2;
pub(crate) const EBML_MAX_SIZE_BYTES: u32 = 0x42f3;
pub(crate) const DOC_TYPE: u32 = 0x4282;
pub(crate) const DOC_TYPE_VERSION: u32 = 0x4287;
pub(crate) const DOC_TYPE_READ_VERSION: u32 = 0x4285;
pub(crate) const DOC_TYPE_EXTENSION: u32 = 0x4281;
pub(crate) const SEGMENT: u32 = 0x1853_8067;

pub(crate) const INFO: u32 = 0x1549_a966;
pub(crate) const TIMESTAMP_SCALE: u32 = 0x2a_d7b1;
pub(crate) const DURATION: u32 = 0x4489;

pub(crate) const TRACKS: u32 = 0x1654_ae6b;
pub(crate) const TRACK: u32 = 0xae;
pub(crate) const TRACK_NUMBER: u32 = 0xd7;
pub(crate) const TRACK_TYPE: u32 = 0x83;
pub(crate) const TRACK_NAME: u32 = 0x536e;
pub(crate) const TRACK_LANGUAGE: u32 = 0x22_b59c;
/// A tag of BCP 47, which replaces the other one.
pub(crate) const TRACK_LANGUAGE_TAG: u32 = 0x22_b59d;
pub(crate) const TRACK_IS_DEFAULT: u32 = 0x88;
pub(crate) const CODEC: u32 = 0x86;
pub(crate) const CODEC_PRIVATE: u32 = 0x63a2;
pub(crate) const CODEC_DELAY: u32 = 0x56aa;
pub(crate) const AUDIO: u32 = 0xe1;
pub(crate) const SAMPLE_RATE: u32 = 0xb5;
pub(crate) const CHANNELS: u32 = 0x9f;
pub(crate) const BIT_DEPTH: u32 = 0x6264;
pub(crate) const ENCODINGS: u32 = 0x6d80;
pub(crate) const ENCODING: u32 = 0x6240;
pub(crate) const ENCODING_SCOPE: u32 = 0x5032;
pub(crate) const COMPRESSION: u32 = 0x5034;
pub(crate) const COMPRESSION_ALGORITHM: u32 = 0x4254;
pub(crate) const COMPRESSION_SETTINGS: u32 = 0x4255;

pub(crate) const CLUSTER: u32 = 0x1f43_b675;
pub(crate) const TIMESTAMP: u32 = 0xe7;
pub(crate) const SIMPLE_BLOCK: u32 = 0xa3;
pub(crate) const BLOCK_GROUP: u32 = 0xa0;
pub(crate) const BLOCK: u32 = 0xa1;
pub(crate) const DISCARD_PADDING: u32 = 0x75a2;
pub(crate) const REFERENCE_BLOCK: u32 = 0xfb;
pub(crate) const CHECKSUM: u32 = 0xbf;
pub(crate) const VOID: u32 = 0xec;

pub(crate) const SEEK_HEAD: u32 = 0x114d_9b74;
pub(crate) const SEEK: u32 = 0x4dbb;
pub(crate) const SEEK_ID: u32 = 0x53ab;
pub(crate) const SEEK_POSITION: u32 = 0x53ac;
pub(crate) const CUES: u32 = 0x1c53_bb6b;
pub(super) const CUE_POINT: u32 = 0xbb;
pub(super) const CUE_TIME: u32 = 0xb3;
pub(super) const CUE_TRACK_POSITIONS: u32 = 0xb7;
#[cfg(feature = "repair")]
pub(super) const CUE_TRACK: u32 = 0xf7;
/// Counted from the start of the segment.
pub(super) const CUE_CLUSTER_POSITION: u32 = 0xf1;
pub(crate) const TAGS: u32 = 0x1254_c367;
pub(crate) const CHAPTERS: u32 = 0x1043_a770;
pub(crate) const ATTACHMENTS: u32 = 0x1941_a469;

/// Lie in a segment beside the clusters.
pub(crate) const TOP: [u32; 7] = [INFO, TRACKS, SEEK_HEAD, CUES, TAGS, CHAPTERS, ATTACHMENTS];

/// What else may lie in a cluster.
const OTHERS: [u32; 4] = [
    0xa7,   // Position
    0xab,   // PrevSize
    0x5854, // SilentTracks
    0xaf,   // EncryptedBlock
];

pub(crate) fn is_top(id: u32) -> bool {
    TOP.contains(&id)
}

pub(crate) fn is_harmless(id: u32) -> bool {
    matches!(id, CHECKSUM | VOID) || is_top(id) || OTHERS.contains(&id)
}

/// Whether an element may be the first one in a cluster.
pub(super) fn is_in_cluster(id: u32) -> bool {
    matches!(id, TIMESTAMP | SIMPLE_BLOCK | BLOCK_GROUP | CHECKSUM | VOID) || OTHERS.contains(&id)
}

#[cfg(any(feature = "cut", feature = "tags"))]
pub(crate) const TAG: u32 = 0x7373;
#[cfg(any(feature = "cut", feature = "tags"))]
pub(crate) const SIMPLE_TAG: u32 = 0x67c8;
#[cfg(any(feature = "cut", feature = "tags"))]
pub(crate) const TAG_NAME: u32 = 0x45a3;

/// Of tags, and of pictures, which are files inside of the file.
#[cfg(feature = "tags")]
pub(crate) mod tag {
    pub(crate) use super::{SIMPLE_TAG, TAG, TAG_NAME as NAME};

    pub(crate) const TITLE: u32 = 0x7ba9;
    pub(crate) const TARGETS: u32 = 0x63c0;
    pub(crate) const TARGET_LEVEL: u32 = 0x68ca;
    pub(crate) const TARGET_TRACK: u32 = 0x63c5;
    /// A track, an edition, a chapter and an attached file.
    pub(crate) const TARGET_PARTS: [u32; 4] = [TARGET_TRACK, 0x63c9, 0x63c4, 0x63c6];
    /// The number of a track by which tags name it.
    pub(crate) const TRACK_ID: u32 = 0x73c5;
    pub(crate) const LANGUAGE: u32 = 0x447a;
    pub(crate) const TEXT: u32 = 0x4487;
    pub(crate) const ATTACHED_FILE: u32 = 0x61a7;
    pub(crate) const FILE_DESCRIPTION: u32 = 0x467e;
    pub(crate) const FILE_NAME: u32 = 0x466e;
    pub(crate) const FILE_TYPE: u32 = 0x4660;
    pub(crate) const FILE_DATA: u32 = 0x465c;
    pub(crate) const FILE_ID: u32 = 0x46ae;
    pub(crate) const EDITION: u32 = 0x45b9;
    pub(crate) const CHAPTER: u32 = 0xb6;
    pub(crate) const CHAPTER_ID: u32 = 0x73c4;
    pub(crate) const CHAPTER_START: u32 = 0x91;
    pub(crate) const CHAPTER_END: u32 = 0x92;
    pub(crate) const CHAPTER_HIDDEN: u32 = 0x98;
    pub(crate) const CHAPTER_DISPLAY: u32 = 0x80;
    pub(crate) const CHAPTER_TITLE: u32 = 0x85;
    pub(crate) const CHAPTER_LANGUAGE: u32 = 0x437c;
}
