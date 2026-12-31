//! Tags and the headers of the video and sound in them.

#[cfg(feature = "rewrite")]
use std::borrow::Cow;

use crate::{containers::fourcc, media::VideoCodec};

pub(super) const TAG_HEADER: usize = 11;
/// Size of the tag before, behind every tag.
pub(super) const TAIL: usize = size_of::<u32>();
pub(super) const AUDIO: u8 = 8;
pub(super) const VIDEO: u8 = 9;
pub(super) const SCRIPT: u8 = 18;
const ENCRYPTED: u8 = 0x20;
/// Tracks behind the first ones have their number above the kind of the tag.
const TRACK_SHIFT: u32 = 8;
#[cfg(feature = "rewrite")]
pub(super) const FOURCC_END: usize = 5;
/// Behind the number of the track in tags that have one.
#[cfg(feature = "rewrite")]
pub(super) const TRACK_END: usize = 7;
const LONGEST_COMPOSITION_TIME: i32 = 1 << 23;
const COMPOSITION_SIZE: usize = 3;
const VVC: [u8; 4] = *b"vvc1";

/// Header of a tag.
#[derive(Debug, Clone, Copy)]
pub(super) struct Tag {
    pub(super) kind: u8,
    pub(super) is_encrypted: bool,
    pub(super) start: usize,
    pub(super) size: usize,
    pub(super) time: i64,
    /// What the first two bytes of the body should be, when they are damaged.
    pub(super) marks: Option<[u8; 2]>,
}

impl Tag {
    pub(super) fn parse(data: &[u8], start: usize) -> Option<Self> {
        Self::parse_kind(data, start, |kind| matches!(kind, AUDIO | VIDEO | SCRIPT))
    }

    fn parse_kind(data: &[u8], start: usize, is_known: impl Fn(u8) -> bool) -> Option<Self> {
        let header = data.get(start..)?.first_chunk::<TAG_HEADER>()?;
        let &[kind, s2, s1, s0, t2, t1, t0, t3, 0, 0, 0] = header else {
            return None;
        };
        is_known(kind & !ENCRYPTED).then(|| Self {
            kind: kind & !ENCRYPTED,
            is_encrypted: kind & ENCRYPTED != 0,
            start,
            size: u32::from_be_bytes([0, s2, s1, s0]) as usize,
            time: i64::from(i32::from_be_bytes([t3, t2, t1, t0])),
            marks: None,
        })
    }

    /// Whether a tag of a kind that no program knows ends the file, as servers of Real leave their own notes there. In all other places, and
    /// when the kind is a single bit away from a known one, it is taken for a damaged tag.
    pub(super) fn is_foreign_end(data: &[u8], start: usize) -> bool {
        const LEAST_WRONG_BITS: u32 = 2;
        let Some(&kind) = data.get(start) else { return false };
        let is_far = |known: u8| (kind ^ known).count_ones() >= LEAST_WRONG_BITS;
        let has_own_kind = [AUDIO, VIDEO, SCRIPT]
            .iter()
            .all(|&known| is_far(known) && is_far(known | ENCRYPTED));
        let tag = Self::parse_kind(data, start, |_| true);
        has_own_kind && tag.is_some_and(|tag| tag.end() + TAIL == data.len() && tag.is_confirmed(data))
    }

    pub(super) const fn body(self) -> usize {
        self.start + TAG_HEADER
    }

    pub(super) const fn end(self) -> usize {
        self.body() + self.size
    }

    /// The size behind the tag agrees.
    pub(super) fn is_confirmed(self, data: &[u8]) -> bool {
        let tail = data.get(self.end()..).and_then(<[u8]>::first_chunk::<TAIL>);
        tail.is_some_and(|&tail| u32::from_be_bytes(tail) as usize == TAG_HEADER + self.size)
    }
}

/// What the body of a video or audio tag holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Content {
    Config,
    Frame { composition: i32 },
    Nothing,
}

/// Kinds of packets in the headers of Enhanced RTMP that say more headers follow.
pub(super) const VIDEO_TRACKS: u8 = 6;
pub(super) const AUDIO_TRACKS: u8 = 5;
const EXTENDED: u8 = 7;
const CONFIG: u8 = 0;
const FRAME: u8 = 1;
/// A frame shown at the time of the tag.
const FRAME_AT_ONCE: u8 = 3;
/// Stands for the codec of tags that nobody can read yet.
const UNKNOWN: [u8; 4] = *b"MULT";

/// Part of a tag that belongs to one track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Piece {
    track: u8,
    id: [u8; 4],
    packet: u8,
    /// Place of the data.
    start: usize,
    end: usize,
    /// Nothing else is in the tag, and its header is one that every reader of the format knows.
    is_alone: bool,
}

/// Reads the headers of Enhanced RTMP (version 2, `ExVideoTagHeader` and `ExAudioTagHeader`).
struct Reader<'d> {
    data: &'d [u8],
    at: usize,
}

impl Reader<'_> {
    fn array<const SIZE: usize>(&mut self) -> Option<[u8; SIZE]> {
        let bytes = *self.data.get(self.at..)?.first_chunk()?;
        self.at += SIZE;
        Some(bytes)
    }

    fn byte(&mut self) -> Option<u8> {
        let [byte] = self.array::<1>()?;
        Some(byte)
    }

    /// Skips what `ModEx` headers add, which are parts of a millisecond, and returns the kind of packet behind them.
    fn skip_extension(&mut self) -> Option<u8> {
        const LONG: usize = 256;
        let mut size = usize::from(self.byte()?) + 1;
        if size == LONG {
            size = usize::from(u16::from_be_bytes(self.array()?)) + 1;
        }
        self.at += size;
        self.byte().map(|kinds| kinds & 0xF)
    }

    /// The parts of the tag; `several` is the kind of packet that announces the numbers of tracks.
    fn pieces(&mut self, several: u8) -> Option<Vec<Piece>> {
        const ONE_TRACK: u8 = 0;
        const SEVERAL_CODECS: u8 = 2;
        const MOST: usize = 1 << u8::BITS;
        let end = self.data.len();
        let mut packet = self.byte()? & 0xF;
        let mut is_alone = true;
        while packet == EXTENDED {
            is_alone = false;
            packet = self.skip_extension()?;
        }
        if packet != several {
            let id = self.array()?;
            return Some(vec![Piece {
                track: 0,
                id,
                packet,
                start: self.at,
                end,
                is_alone,
            }]);
        }
        let kinds = self.byte()?;
        let (kind, packet) = (kinds >> 4, kinds & 0xF);
        if kind > SEVERAL_CODECS || packet == several || packet == EXTENDED {
            return Some(vec![Piece {
                track: 0,
                id: UNKNOWN,
                packet: FRAME,
                start: self.at,
                end,
                is_alone,
            }]);
        }
        let shared = if kind == SEVERAL_CODECS {
            None
        } else {
            Some(self.array()?)
        };
        let mut pieces = Vec::new();
        loop {
            let id = if let Some(id) = shared { id } else { self.array()? };
            let track = self.byte()?;
            let size = if kind == ONE_TRACK {
                end - self.at
            } else {
                let [high, middle, low] = self.array()?;
                u32::from_be_bytes([0, high, middle, low]) as usize
            };
            let start = self.at;
            self.at = start.checked_add(size).filter(|&at| at <= end)?;
            pieces.push(Piece {
                track,
                id,
                packet,
                start,
                end: self.at,
                is_alone: is_alone && kind == ONE_TRACK,
            });
            if self.at == end {
                return Some(pieces);
            }
            if pieces.len() == MOST {
                return None;
            }
        }
    }
}

/// What a tag holds for one track.
#[derive(Debug, Clone, Copy)]
pub(super) struct Body {
    /// `None` for sound.
    pub(super) codec: Option<VideoCodec>,
    pub(super) is_key: bool,
    pub(super) content: Content,
    /// Place of the data.
    pub(super) start: usize,
    end: usize,
    /// Present with the headers of Enhanced RTMP.
    piece: Option<Piece>,
}

fn signed_24(bytes: [u8; 3]) -> i32 {
    let [high, middle, low] = bytes;
    let value = i32::from_be_bytes([0, high, middle, low]);
    if value >= LONGEST_COMPOSITION_TIME {
        value - 2 * LONGEST_COMPOSITION_TIME
    } else {
        value
    }
}

impl Body {
    /// One for each track in the tag, `None` when its header cannot be read.
    pub(super) fn all(tag: Tag, data: &[u8]) -> Option<Vec<Self>> {
        if tag.kind == AUDIO {
            return Self::of_sound(data);
        }
        const KEY: u8 = 1;
        const COMMAND: u8 = 5;
        const METADATA: u8 = 4;
        const ENHANCED: u8 = 0x80;
        let &first = data.first()?;
        let kind = first >> 4 & 7;
        let mut body = Self {
            codec: None,
            is_key: kind == KEY,
            content: Content::Frame { composition: 0 },
            start: 1,
            end: data.len(),
            piece: None,
        };
        if first & ENHANCED != 0 {
            if kind == COMMAND && first & 0xF != METADATA {
                body.codec = Some(VideoCodec::Other(UNKNOWN));
                body.content = Content::Nothing;
                return Some(vec![body]);
            }
            let pieces = Reader { data, at: 0 }.pieces(VIDEO_TRACKS)?;
            return pieces.into_iter().map(|piece| body.with_video(piece, data)).collect();
        }
        let codec = match first & 0xF {
            2 => VideoCodec::Sorenson,
            3 => VideoCodec::Other(*b"FSV1"),
            4 => VideoCodec::Other(*b"VP6F"),
            5 => VideoCodec::Other(*b"VP6A"),
            6 => VideoCodec::Other(*b"FSV2"),
            7 => VideoCodec::H264,
            12 => VideoCodec::Hevc,
            code => VideoCodec::Other([b'F', b'L', b'V', b'0' + code]),
        };
        body.codec = Some(codec);
        if matches!(codec, VideoCodec::H264 | VideoCodec::Hevc) {
            let &[_, packet, high, middle, low] = data.first_chunk::<5>()?;
            body.start = 5;
            body.content = match packet {
                0 => Content::Config,
                1 => Content::Frame {
                    composition: signed_24([high, middle, low]),
                },
                _ => Content::Nothing,
            };
        }
        if kind == COMMAND {
            body.content = Content::Nothing;
        }
        Some(vec![body])
    }

    fn with_piece(mut self, piece: Piece) -> Self {
        (self.start, self.end) = (piece.start, piece.end);
        self.piece = Some(piece);
        self
    }

    fn with_video(self, piece: Piece, data: &[u8]) -> Option<Self> {
        let codec = fourcc::codec_of(piece.id);
        let mut body = self.with_piece(piece);
        body.codec = Some(codec);
        body.content = match piece.packet {
            CONFIG => Content::Config,
            FRAME if matches!(codec, VideoCodec::H264 | VideoCodec::Hevc | VideoCodec::Other(VVC)) => {
                let times = data.get(piece.start..piece.end)?.first_chunk::<COMPOSITION_SIZE>()?;
                body.start += COMPOSITION_SIZE;
                Content::Frame {
                    composition: signed_24(*times),
                }
            }
            FRAME | FRAME_AT_ONCE => Content::Frame { composition: 0 },
            _ => Content::Nothing,
        };
        Some(body)
    }

    fn of_sound(data: &[u8]) -> Option<Vec<Self>> {
        const ENHANCED: u8 = 9;
        const AAC: u8 = 10;
        let content = |packet: u8| match packet {
            CONFIG => Content::Config,
            FRAME => Content::Frame { composition: 0 },
            _ => Content::Nothing,
        };
        let &first = data.first()?;
        let mut body = Self {
            codec: None,
            is_key: true,
            content: Content::Frame { composition: 0 },
            start: 1,
            end: data.len(),
            piece: None,
        };
        match first >> 4 {
            AAC => {
                body.start = 2;
                body.content = content(*data.get(1)?);
            }
            ENHANCED => {
                let pieces = Reader { data, at: 0 }.pieces(AUDIO_TRACKS)?;
                let bodies = pieces.into_iter().map(|piece| Self {
                    content: content(piece.packet),
                    ..body.with_piece(piece)
                });
                return Some(bodies.collect());
            }
            _ => {}
        }
        Some(vec![body])
    }

    pub(super) fn track(&self) -> u32 {
        let kind = if self.codec.is_some() { VIDEO } else { AUDIO };
        let number = self.piece.map_or(0, |piece| piece.track);
        u32::from(number) << TRACK_SHIFT | u32::from(kind)
    }

    /// The name of the codec in the headers of Enhanced RTMP.
    pub(super) fn id(&self) -> Option<[u8; 4]> {
        self.piece.map(|piece| piece.id)
    }

    pub(super) fn payload<'d>(&self, data: &'d [u8]) -> &'d [u8] {
        data.get(self.start..self.end).unwrap_or_default()
    }

    /// Header of a tag that holds nothing but this body.
    #[cfg(feature = "rewrite")]
    pub(super) fn header<'d>(&self, data: &'d [u8]) -> Cow<'d, [u8]> {
        let Some(piece) = self.piece.filter(|piece| !piece.is_alone) else {
            return Cow::Borrowed(data.get(..self.start).unwrap_or_default());
        };
        let several = if self.codec.is_some() {
            VIDEO_TRACKS
        } else {
            AUDIO_TRACKS
        };
        let first = data.first().map_or(0, |first| first & 0xF0 | several);
        let mut header = vec![first, piece.packet];
        header.extend(piece.id);
        header.push(piece.track);
        header.extend_from_slice(data.get(piece.start..self.start).unwrap_or_default());
        Cow::Owned(header)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(kind: u8, data: &[u8]) -> Option<Vec<Body>> {
        let tag = Tag {
            kind,
            is_encrypted: false,
            start: 0,
            size: data.len(),
            time: 0,
            marks: None,
        };
        Body::all(tag, data)
    }

    #[test]
    fn several_tracks_with_one_codec() {
        let data = b"\x96\x11hvc1\x00\0\0\x05\0\0\x28ab\x01\0\0\x04\0\0\0c";
        let bodies = all(VIDEO, data).unwrap();
        let found: Vec<_> = bodies
            .iter()
            .map(|body| (body.track(), body.content, body.payload(data)))
            .collect();
        let frame = |composition| Content::Frame { composition };
        assert_eq!(found, [(9, frame(40), &b"ab"[..]), (0x109, frame(0), &b"c"[..])]);
        assert!(
            bodies
                .iter()
                .all(|body| body.codec == Some(VideoCodec::Hevc) && body.is_key)
        );
    }

    #[test]
    fn several_tracks_with_their_own_codecs() {
        let data = b"\x95\x20mp4a\x00\0\0\x01xfLaC\x02\0\0\x00";
        let bodies = all(AUDIO, data).unwrap();
        let found: Vec<_> = bodies
            .iter()
            .map(|body| (body.track(), body.id(), body.content))
            .collect();
        let expected = [
            (8, Some(*b"mp4a"), Content::Config),
            (0x208, Some(*b"fLaC"), Content::Config),
        ];
        assert_eq!(found, expected);
    }

    #[test]
    fn extensions_are_skipped() {
        let short = b"\x97\x02\x01\x02\x03\x03av01x";
        let body = all(VIDEO, short).unwrap()[0];
        assert_eq!((body.codec, body.payload(short)), (Some(VideoCodec::Av1), &b"x"[..]));
        let long = [&b"\x97\xFF\x01\x00"[..], &[7; 257], b"\x03av01x"].concat();
        assert_eq!(all(VIDEO, &long).unwrap()[0].payload(&long), b"x");
        assert!(all(VIDEO, &long[..200]).is_none());
    }

    #[test]
    fn sizes_that_lie() {
        assert!(all(VIDEO, b"\x96\x11av01\x00\0\0\x05ab").is_none());
        assert!(all(VIDEO, b"\x96\x11hvc1\x00\0\0\x02ab").is_none());
        let unknown = all(VIDEO, b"\x96\x31av01").unwrap();
        assert_eq!(unknown[0].codec, Some(VideoCodec::Other(UNKNOWN)));
    }

    #[cfg(feature = "rewrite")]
    #[test]
    fn headers_of_a_single_track() {
        let data = b"\x96\x11hvc1\x00\0\0\x05\0\0\x28ab\x01\0\0\x04\0\0\0c";
        let bodies = all(VIDEO, data).unwrap();
        assert_eq!(&*bodies[1].header(data), b"\x96\x01hvc1\x01\0\0\0");
        let alone = b"\xA1hvc1\0\0\x28ab";
        assert_eq!(&*all(VIDEO, alone).unwrap()[0].header(alone), &alone[..8]);
    }
}
