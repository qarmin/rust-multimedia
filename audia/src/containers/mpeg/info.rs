//! The first frame of many files holds no sound but tells how long the file is: the tags of Xing and LAME, and VBRI.

#[cfg(feature = "repair")]
use core::ops::Range;

use crate::codecs::mpeg::{
    DECODER_DELAY,
    header::{FrameHeader, Layer},
};

pub(super) const VARIABLE: &[u8] = b"Xing";
pub(super) const CONSTANT: &[u8] = b"Info";
const TAGS: [&[u8]; 2] = [VARIABLE, CONSTANT];
/// From the start of the tag; the fields that the flags tell follow.
const FLAGS_PLACE: usize = 4;
const CHECKSUM_BYTES: usize = 2;
/// Place of the tag of Fraunhofer behind the header.
const VBRI_PLACE: usize = 32;
pub(super) const TABLE_BYTES: usize = 100;
/// From the name of the encoder to the numbers of samples it added.
pub(super) const DELAY_PLACE: usize = 21;
/// Encoders whose numbers can be trusted.
const ENCODERS: [&[u8]; 3] = [b"LAME", b"Lavf", b"Lavc"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StreamInfo {
    /// Frames of sound, without this one.
    pub(super) frames: Option<u32>,
    /// Bytes of all frames, usually with this one.
    pub(super) bytes: Option<u32>,
    pub(super) gapless: Option<Gapless>,
    /// `None` for VBRI.
    pub(super) layout: Option<Layout>,
}

/// Where the fields of a description are in its frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Layout {
    pub(super) frames: Option<usize>,
    pub(super) bytes: Option<usize>,
    pub(super) table: Option<usize>,
    /// Name of the encoder and what it tells, when it can be trusted.
    pub(super) encoder: Option<usize>,
}

/// Samples that the encoder added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Gapless {
    pub(crate) delay: u32,
    pub(crate) padding: u32,
}

impl Gapless {
    /// For sound that is played to its last sample.
    pub(crate) const NO_PADDING: u32 = DECODER_DELAY;

    /// Samples that can be hidden at the start: what every decoder delays, and what 12 bits can tell.
    #[cfg(feature = "cut")]
    pub(crate) const LEAST_AT_START: u32 = DECODER_DELAY;
    #[cfg(feature = "cut")]
    pub(crate) const MOST_AT_START: u32 = DECODER_DELAY + 0xfff;

    /// So that these samples at both ends are not played.
    #[cfg(feature = "cut")]
    pub(crate) const fn hiding(start: u32, end: u32) -> Self {
        Self {
            delay: start.saturating_sub(DECODER_DELAY),
            padding: end + DECODER_DELAY,
        }
    }

    pub(super) const fn from_bytes([first, second, third]: [u8; 3]) -> Self {
        Self {
            delay: (first as u32) << 4 | second as u32 >> 4,
            padding: (second as u32 & 0xf) << 8 | third as u32,
        }
    }

    #[cfg(feature = "repair")]
    pub(super) const fn to_bytes(self) -> [u8; 3] {
        let [_, first, second, third] = (self.delay << 12 | self.padding & 0xfff).to_be_bytes();
        [first, second, third]
    }

    /// Samples at the start of the decoded sound that are not to be played.
    pub(super) const fn start(self) -> u32 {
        self.delay + DECODER_DELAY
    }

    /// The same at the end. What the decoder delays is lost when the padding is shorter.
    pub(super) const fn end(self) -> u32 {
        self.padding.saturating_sub(DECODER_DELAY)
    }
}

impl StreamInfo {
    /// Up to the end of the fields of LAME.
    pub(super) const fn most_bytes(header: FrameHeader) -> usize {
        const NAME_AND_NUMBERS: usize = 4 + 4 + 4 + 4 + TABLE_BYTES + 4;
        const OF_ENCODER: usize = 36;
        let checksum = if header.has_crc { CHECKSUM_BYTES } else { 0 };
        FrameHeader::BYTES + header.side_info_bytes() + checksum + NAME_AND_NUMBERS + OF_ENCODER
    }

    /// Reads the description out of a frame, `None` when it holds sound.
    pub(super) fn parse(frame: &[u8]) -> Option<Self> {
        let header = FrameHeader::parse(frame).filter(|header| header.layer == Layer::III)?;
        let body = frame.get(FrameHeader::BYTES..)?;
        if let Some(tag) = body.get(VBRI_PLACE..).and_then(|rest| rest.strip_prefix(b"VBRI")) {
            return Some(Self {
                bytes: number(tag, 6),
                frames: number(tag, 10),
                gapless: None,
                layout: None,
            });
        }
        let checksum = if header.has_crc { CHECKSUM_BYTES } else { 0 };
        // Some programs forget the checksum.
        let places = [header.side_info_bytes() + checksum, header.side_info_bytes()];
        let mut places = places.into_iter().map(|place| FrameHeader::BYTES + place);
        places.find_map(|place| parse_xing(frame, place))
    }
}

/// Where the music lies, counted from the start of the frame that describes it, and the checksum over it that LAME writes.
#[cfg(feature = "repair")]
pub(crate) fn told_music(frame: &[u8]) -> Option<(Range<u64>, u16)> {
    /// From the name of the encoder.
    const LENGTH_PLACE: usize = 28;
    const CHECKSUM_PLACE: usize = 32;
    let encoder = StreamInfo::parse(frame)?.layout?.encoder?;
    let first = FrameHeader::parse(frame)?.frame_bytes(None)? as u64;
    let end = u64::from(number(frame, encoder + LENGTH_PLACE)?);
    let checksum = frame.get(encoder + CHECKSUM_PLACE..)?.first_chunk()?;
    (first < end).then_some((first..end, u16::from_be_bytes(*checksum)))
}

fn parse_xing(frame: &[u8], place: usize) -> Option<StreamInfo> {
    let tag = frame.get(place..)?;
    if !TAGS.iter().any(|name| tag.starts_with(name)) {
        return None;
    }
    let flags = number(tag, FLAGS_PLACE)?;
    let mut next = place + FLAGS_PLACE + 4;
    let mut field = |bit: u32, len: usize| {
        let is_there = flags >> bit & 1 != 0 && next + len <= frame.len();
        let field = is_there.then_some(next);
        next += if is_there { len } else { 0 };
        field
    };
    let mut layout = Layout {
        frames: field(0, 4),
        bytes: field(1, 4),
        table: field(2, TABLE_BYTES),
        encoder: None,
    };
    let _quality = field(3, 4);
    let rest = frame.get(next..).unwrap_or_default();
    layout.encoder = ENCODERS.iter().any(|name| rest.starts_with(name)).then_some(next);
    let gapless = rest.get(DELAY_PLACE..).and_then(|rest| rest.first_chunk());
    Some(StreamInfo {
        frames: layout.frames.and_then(|place| number(frame, place)),
        bytes: layout.bytes.and_then(|place| number(frame, place)),
        gapless: layout.encoder.and(gapless).copied().map(Gapless::from_bytes),
        layout: Some(layout),
    })
}

fn number(data: &[u8], place: usize) -> Option<u32> {
    data.get(place..)?.first_chunk().map(|bytes| u32::from_be_bytes(*bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_all_fields() {
        let mut frame = vec![0xff, 0xfb, 0x90, 0x64];
        frame.extend([0; 32]);
        frame.extend(b"Info\0\0\0\x0f\0\0\x01\x02\0\x01\0\0");
        frame.extend([7; TABLE_BYTES + 4]);
        frame.extend(b"LAME3.100");
        frame.extend([0; 12]);
        frame.extend([0x24, 0x05, 0x67]);
        let expected = StreamInfo {
            frames: Some(0x102),
            bytes: Some(0x10000),
            gapless: Some(Gapless {
                delay: 0x240,
                padding: 0x567,
            }),
            layout: Some(Layout {
                frames: Some(44),
                bytes: Some(48),
                table: Some(52),
                encoder: Some(156),
            }),
        };
        assert_eq!(StreamInfo::parse(&frame), Some(expected));
        let frame = &frame[..80];
        assert_eq!(StreamInfo::parse(frame).unwrap().gapless, None);
        assert_eq!(StreamInfo::parse(&frame[..36]), None);
    }

    #[test]
    fn reads_vbri() {
        let mut frame = vec![0xff, 0xfb, 0x90, 0x64];
        frame.extend([0; 32]);
        frame.extend(b"VBRI\0\x01\x02\x40\0\x4b\0\0\x10\0\0\0\0\x20");
        let info = StreamInfo::parse(&frame).unwrap();
        assert_eq!((info.frames, info.bytes, info.gapless), (Some(32), Some(4096), None));
    }
}
