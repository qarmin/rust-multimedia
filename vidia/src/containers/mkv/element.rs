//! EBML elements, RFC 8794.

use crate::error::{Error, Result};

/// Element identifiers of RFC 9559, with their marker bits.
pub(super) mod id {
    pub(in super::super) const EBML: u32 = 0x1A45_DFA3;
    pub(in super::super) const SEGMENT: u32 = 0x1853_8067;
    pub(in super::super) const SEEK_HEAD: u32 = 0x114D_9B74;
    pub(in super::super) const SEEK: u32 = 0x4DBB;
    pub(in super::super) const SEEK_ID: u32 = 0x53AB;
    pub(in super::super) const SEEK_POSITION: u32 = 0x53AC;
    pub(in super::super) const INFO: u32 = 0x1549_A966;
    pub(in super::super) const TIMESTAMP_SCALE: u32 = 0x2A_D7B1;
    pub(in super::super) const DURATION: u32 = 0x4489;
    pub(in super::super) const TRACKS: u32 = 0x1654_AE6B;
    pub(in super::super) const TRACK_ENTRY: u32 = 0xAE;
    pub(in super::super) const TRACK_NUMBER: u32 = 0xD7;
    pub(in super::super) const TRACK_TYPE: u32 = 0x83;
    pub(in super::super) const DEFAULT_DURATION: u32 = 0x23_E383;
    #[cfg(feature = "rewrite")]
    pub(in super::super) const DEFAULT_FIELD_DURATION: u32 = 0x23_4E7A;
    pub(in super::super) const CODEC_ID: u32 = 0x86;
    pub(in super::super) const CODEC_PRIVATE: u32 = 0x63A2;
    pub(in super::super) const CODEC_DELAY: u32 = 0x56AA;
    pub(in super::super) const VIDEO: u32 = 0xE0;
    pub(in super::super) const FLAG_INTERLACED: u32 = 0x9A;
    pub(in super::super) const FIELD_ORDER: u32 = 0x9D;
    pub(in super::super) const PIXEL_WIDTH: u32 = 0xB0;
    pub(in super::super) const PIXEL_HEIGHT: u32 = 0xBA;
    pub(in super::super) const CROP_BOTTOM: u32 = 0x54AA;
    pub(in super::super) const CROP_TOP: u32 = 0x54BB;
    pub(in super::super) const CROP_LEFT: u32 = 0x54CC;
    pub(in super::super) const CROP_RIGHT: u32 = 0x54DD;
    pub(in super::super) const DISPLAY_WIDTH: u32 = 0x54B0;
    pub(in super::super) const DISPLAY_HEIGHT: u32 = 0x54BA;
    pub(in super::super) const DISPLAY_UNIT: u32 = 0x54B2;
    pub(in super::super) const PROJECTION: u32 = 0x7670;
    pub(in super::super) const PROJECTION_YAW: u32 = 0x7673;
    pub(in super::super) const PROJECTION_ROLL: u32 = 0x7675;
    pub(in super::super) const COLOUR: u32 = 0x55B0;
    pub(in super::super) const MATRIX_COEFFICIENTS: u32 = 0x55B1;
    pub(in super::super) const RANGE: u32 = 0x55B9;
    pub(in super::super) const TRANSFER_CHARACTERISTICS: u32 = 0x55BA;
    pub(in super::super) const PRIMARIES: u32 = 0x55BB;
    pub(in super::super) const MAX_CLL: u32 = 0x55BC;
    pub(in super::super) const MAX_FALL: u32 = 0x55BD;
    pub(in super::super) const MASTERING_METADATA: u32 = 0x55D0;
    pub(in super::super) const PRIMARY_R_X: u32 = 0x55D1;
    pub(in super::super) const PRIMARY_R_Y: u32 = 0x55D2;
    pub(in super::super) const PRIMARY_G_X: u32 = 0x55D3;
    pub(in super::super) const PRIMARY_G_Y: u32 = 0x55D4;
    pub(in super::super) const PRIMARY_B_X: u32 = 0x55D5;
    pub(in super::super) const PRIMARY_B_Y: u32 = 0x55D6;
    pub(in super::super) const WHITE_X: u32 = 0x55D7;
    pub(in super::super) const WHITE_Y: u32 = 0x55D8;
    pub(in super::super) const LUMINANCE_MAX: u32 = 0x55D9;
    pub(in super::super) const LUMINANCE_MIN: u32 = 0x55DA;
    pub(in super::super) const AUDIO: u32 = 0xE1;
    pub(in super::super) const SAMPLING_FREQUENCY: u32 = 0xB5;
    pub(in super::super) const CHANNELS: u32 = 0x9F;
    pub(in super::super) const CONTENT_ENCODINGS: u32 = 0x6D80;
    pub(in super::super) const CONTENT_ENCODING: u32 = 0x6240;
    pub(in super::super) const CONTENT_ENCODING_SCOPE: u32 = 0x5032;
    pub(in super::super) const CONTENT_COMPRESSION: u32 = 0x5034;
    pub(in super::super) const COMPRESSION_ALGORITHM: u32 = 0x4254;
    pub(in super::super) const COMPRESSION_SETTINGS: u32 = 0x4255;
    pub(in super::super) const CLUSTER: u32 = 0x1F43_B675;
    pub(in super::super) const TIMESTAMP: u32 = 0xE7;
    pub(in super::super) const SIMPLE_BLOCK: u32 = 0xA3;
    pub(in super::super) const BLOCK_GROUP: u32 = 0xA0;
    pub(in super::super) const BLOCK: u32 = 0xA1;
    pub(in super::super) const REFERENCE_BLOCK: u32 = 0xFB;
    pub(in super::super) const POSITION: u32 = 0xA7;
    pub(in super::super) const PREVIOUS_SIZE: u32 = 0xAB;
    pub(in super::super) const CUES: u32 = 0x1C53_BB6B;
    pub(in super::super) const CUE_POINT: u32 = 0xBB;
    pub(in super::super) const CUE_TIME: u32 = 0xB3;
    pub(in super::super) const CUE_TRACK_POSITIONS: u32 = 0xB7;
    pub(in super::super) const CUE_TRACK: u32 = 0xF7;
    pub(in super::super) const CUE_CLUSTER_POSITION: u32 = 0xF1;
    pub(in super::super) const CHAPTERS: u32 = 0x1043_A770;
    pub(in super::super) const TAGS: u32 = 0x1254_C367;
    pub(in super::super) const ATTACHMENTS: u32 = 0x1941_A469;
    pub(in super::super) const CRC32: u32 = 0xBF;
    pub(in super::super) const VOID: u32 = 0xEC;

    #[cfg(feature = "convert")]
    pub(in super::super) use of_new_files::*;
    #[cfg(feature = "rewrite")]
    pub(in super::super) use of_writers::*;

    /// Those that only a file made anew needs.
    #[cfg(feature = "convert")]
    mod of_new_files {
        pub(in super::super::super) const TITLE: u32 = 0x7BA9;
        pub(in super::super::super) const MUXING_APP: u32 = 0x4D80;
        pub(in super::super::super) const WRITING_APP: u32 = 0x5741;
        pub(in super::super::super) const NAME: u32 = 0x536E;
        pub(in super::super::super) const LANGUAGE: u32 = 0x22_B59C;
        pub(in super::super::super) const FLAG_LACING: u32 = 0x9C;
        pub(in super::super::super) const PROJECTION_TYPE: u32 = 0x7671;
        pub(in super::super::super) const BIT_DEPTH: u32 = 0x6264;
        pub(in super::super::super) const CHAPTER_UID: u32 = 0x73C4;
        pub(in super::super::super) const CHAPTER_FLAG_HIDDEN: u32 = 0x98;
        pub(in super::super::super) const CHAPTER_DISPLAY: u32 = 0x80;
        pub(in super::super::super) const CHAPTER_STRING: u32 = 0x85;
        pub(in super::super::super) const CHAPTER_LANGUAGE: u32 = 0x437C;
        pub(in super::super::super) const TARGETS: u32 = 0x63C0;
        pub(in super::super::super) const TARGET_TYPE_VALUE: u32 = 0x68CA;
        pub(in super::super::super) const TAG_TRACK_UID: u32 = 0x63C5;
        pub(in super::super::super) const TAG_EDITION_UID: u32 = 0x63C9;
        pub(in super::super::super) const TAG_CHAPTER_UID: u32 = 0x63C4;
        pub(in super::super::super) const TAG_ATTACHMENT_UID: u32 = 0x63C6;
        pub(in super::super::super) const TAG_STRING: u32 = 0x4487;
    }

    /// Those that reading a file has no use for.
    #[cfg(feature = "rewrite")]
    mod of_writers {
        #[cfg(any(
            feature = "convert",
            all(
                feature = "repair",
                feature = "mp4",
                feature = "sound",
                any(feature = "h264", feature = "hevc")
            )
        ))]
        pub(in super::super::super) const TRACK_UID: u32 = 0x73C5;
        pub(in super::super::super) const CODEC_NAME: u32 = 0x25_8688;
        pub(in super::super::super) const SEEK_PRE_ROLL: u32 = 0x56BB;
        pub(in super::super::super) const BLOCK_ADDITION_MAPPING: u32 = 0x41E4;
        pub(in super::super::super) const MAX_BLOCK_ADDITION_ID: u32 = 0x55EE;
        pub(in super::super::super) const STEREO_MODE: u32 = 0x53B8;
        pub(in super::super::super) const BITS_PER_CHANNEL: u32 = 0x55B2;
        pub(in super::super::super) const CHROMA_SUBSAMPLING_HORZ: u32 = 0x55B3;
        pub(in super::super::super) const CHROMA_SUBSAMPLING_VERT: u32 = 0x55B4;
        pub(in super::super::super) const BLOCK_DURATION: u32 = 0x9B;
        pub(in super::super::super) const EDITION_ENTRY: u32 = 0x45B9;
        pub(in super::super::super) const CHAPTER_ATOM: u32 = 0xB6;
        pub(in super::super::super) const CHAPTER_START: u32 = 0x91;
        pub(in super::super::super) const CHAPTER_END: u32 = 0x92;
        pub(in super::super::super) const TAG: u32 = 0x7373;
        pub(in super::super::super) const SIMPLE_TAG: u32 = 0x67C8;
        pub(in super::super::super) const TAG_NAME: u32 = 0x45A3;
    }
}

/// Elements that may lie directly in a segment; one of them ends a cluster of unknown size.
pub(super) const fn is_top_level(id: u32) -> bool {
    matches!(
        id,
        id::SEEK_HEAD
            | id::INFO
            | id::TRACKS
            | id::CLUSTER
            | id::CUES
            | id::CHAPTERS
            | id::TAGS
            | id::ATTACHMENTS
            | id::SEGMENT
            | id::EBML
    )
}

const MAX_ID_BYTES: usize = 4;
const MAX_SIZE_BYTES: usize = 8;
pub(super) const MAX_HEADER_BYTES: usize = MAX_ID_BYTES + MAX_SIZE_BYTES;

/// Number coded with a leading length marker: its value, whether all value bits are ones, and its length in bytes.
fn read_vint(data: &[u8], max_bytes: usize) -> Option<(u64, bool, usize)> {
    let first = *data.first()?;
    let length = first.leading_zeros() as usize + 1;
    if length > max_bytes {
        return None;
    }
    let raw = data
        .get(..length)?
        .iter()
        .fold(0_u64, |value, &byte| value << 8 | u64::from(byte));
    let mask = (1_u64 << (7 * length)) - 1;
    Some((raw & mask, raw & mask == mask, length))
}

pub(super) fn read_size(data: &[u8]) -> Option<(u64, usize)> {
    read_vint(data, MAX_SIZE_BYTES).map(|(value, _, length)| (value, length))
}

/// Signed size difference of EBML lacing.
pub(super) fn read_signed(data: &[u8]) -> Option<(i64, usize)> {
    let (value, _, length) = read_vint(data, MAX_SIZE_BYTES)?;
    let bias = (1_i64 << (7 * length - 1)) - 1;
    Some((value.cast_signed() - bias, length))
}

/// The number that a payload stands for.
pub(super) fn unsigned(payload: &[u8]) -> Option<u64> {
    (payload.len() <= size_of::<u64>()).then(|| payload.iter().fold(0, |value, &byte| value << 8 | u64::from(byte)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Element {
    pub(super) id: u32,
    pub(super) offset: usize,
    pub(super) start: usize,
    /// `None` for an unknown size. May lie behind the end of the file.
    pub(super) end: Option<usize>,
}

impl Element {
    /// Reads the header at `offset`.
    pub(super) fn read(data: &[u8], offset: usize) -> Result<Self> {
        Self::from_header(data.get(offset..).unwrap_or_default(), offset)
    }

    /// The element whose header `rest` begins with, which stands at `offset` in the file.
    pub(super) fn from_header(rest: &[u8], offset: usize) -> Result<Self> {
        let malformed = || Error::Malformed {
            what: "Matroska element header",
            offset: offset as u64,
        };
        let (_, _, id_length) = read_vint(rest, MAX_ID_BYTES).ok_or_else(malformed)?;
        let id = rest
            .iter()
            .take(id_length)
            .fold(0, |value, &byte| value << 8 | u32::from(byte));
        let after_id = rest.get(id_length..).unwrap_or_default();
        let (size, is_unknown, size_length) = read_vint(after_id, MAX_SIZE_BYTES).ok_or_else(malformed)?;
        let start = offset + id_length + size_length;
        Ok(Self {
            id,
            offset,
            start,
            end: (!is_unknown).then(|| start.saturating_add(usize::try_from(size).unwrap_or(usize::MAX))),
        })
    }

    pub(super) fn payload<'a>(&self, data: &'a [u8]) -> &'a [u8] {
        let end = self.end.unwrap_or(data.len()).min(data.len());
        data.get(self.start..end).unwrap_or_default()
    }

    /// A string without the zeros that may stand behind it, as `GStreamer` writes them.
    pub(super) fn string<'a>(&self, data: &'a [u8]) -> &'a [u8] {
        let bytes = self.payload(data);
        let end = bytes.iter().position(|&byte| byte == 0).unwrap_or(bytes.len());
        bytes.get(..end).unwrap_or_default()
    }

    pub(super) fn children<'a>(&self, data: &'a [u8]) -> Children<'a> {
        Children {
            data,
            position: self.start,
            end: self.end.unwrap_or(data.len()).min(data.len()),
        }
    }

    pub(super) fn child(&self, data: &[u8], id: u32) -> Option<Self> {
        self.children(data).flatten().find(|child| child.id == id)
    }

    pub(super) fn unsigned(&self, data: &[u8]) -> Option<u64> {
        unsigned(self.payload(data))
    }

    /// The same element in data where it lies `distance` further behind.
    pub(super) fn moved(self, distance: usize) -> Self {
        Self {
            id: self.id,
            offset: self.offset + distance,
            start: self.start + distance,
            end: self.end.map(|end| end.saturating_add(distance)),
        }
    }

    pub(super) fn float(&self, data: &[u8]) -> Option<f64> {
        let bytes = self.payload(data);
        match bytes.len() {
            4 => bytes.first_chunk().map(|bytes| f64::from(f32::from_be_bytes(*bytes))),
            8 => bytes.first_chunk().map(|bytes| f64::from_be_bytes(*bytes)),
            _ => None,
        }
    }
}

/// Yields the elements of one level. Stops after an error.
pub(super) struct Children<'a> {
    data: &'a [u8],
    position: usize,
    end: usize,
}

impl<'a> Children<'a> {
    /// The elements that the payload of another one consists of, placed in that payload.
    pub(super) const fn of(payload: &'a [u8]) -> Self {
        Self {
            data: payload,
            position: 0,
            end: payload.len(),
        }
    }
}

impl Iterator for Children<'_> {
    type Item = Result<Element>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.position >= self.end {
            return None;
        }
        let element = Element::read(self.data, self.position).and_then(|element| match element.end {
            Some(end) if end <= self.end => Ok(element),
            _ => Err(Error::Malformed {
                what: "size of a Matroska element",
                offset: element.offset as u64,
            }),
        });
        self.position = element
            .as_ref()
            .ok()
            .and_then(|element| element.end)
            .unwrap_or(self.end);
        Some(element)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_sizes_of_every_width() {
        let known = Element::read(&[0xA3, 0x82, 1, 2], 0).unwrap();
        assert_eq!((known.id, known.start, known.end), (id::SIMPLE_BLOCK, 2, Some(4)));
        let long = Element::read(&[0x1F, 0x43, 0xB6, 0x75, 0x01, 0, 0, 0, 0, 0, 0, 5], 0).unwrap();
        assert_eq!((long.id, long.start, long.end), (id::CLUSTER, 12, Some(17)));
        let unknown = Element::read(&[0x1F, 0x43, 0xB6, 0x75, 0xFF], 0).unwrap();
        assert_eq!(unknown.end, None);
        Element::read(&[0x00, 0x82], 0).unwrap_err();
        Element::read(&[0xA3], 0).unwrap_err();
    }

    #[test]
    fn signed_sizes_are_biased() {
        assert_eq!(read_signed(&[0xBF]), Some((0, 1)));
        assert_eq!(read_signed(&[0x80]), Some((-63, 1)));
        assert_eq!(read_signed(&[0x5F, 0xFF]), Some((0, 2)));
    }
}
