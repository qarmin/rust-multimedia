//! Program streams of MPEG-2 (ISO/IEC 13818-1, section 2.5) and the system streams of MPEG-1 (ISO/IEC 11172-1), as in
//! VOB and MPG files.

use std::{
    collections::BTreeMap,
    ops::{Range, RangeInclusive},
};

use super::{
    Layer, Piece,
    announced::Announced,
    pes::{self, PREFIX, PRIVATE},
    stream::Kind,
};
use crate::{
    containers::units::START_CODE,
    error::{Error, Result},
    format::{codec_of_stream, pack_size, program_stream_start, program_unit_size},
    limits::Cancel,
    media::{AudioCodec, VideoCodec},
    search::occurrences,
};

const PROGRAM_END: u8 = 0xB9;
const PACK: u8 = 0xBA;
/// Tells the codecs, which only streams with others than those of MPEG need.
const STREAM_MAP: u8 = 0xBC;
const FIRST_AUDIO: u8 = 0xC0;
const LAST_AUDIO: u8 = 0xDF;
const FIRST_VIDEO: u8 = 0xE0;
const LAST_VIDEO: u8 = 0xEF;
/// The lowest code of a packet; lower ones belong to coded video.
const FIRST_STREAM: u8 = 0xB9;
/// Of sectors behind an end code.
const FILLER: u8 = 0xFF;
/// Private streams of DVDs that hold sound: AC-3, DTS and PCM.
const PRIVATE_AUDIO: RangeInclusive<u8> = 0x80..=0xAF;
const PRIVATE_AC3: RangeInclusive<u8> = 0x80..=0x87;
/// A stream map is repeated often, in a recording that was cut it is behind the first pictures.
const MAP_SEARCH: usize = 1 << 20;

#[derive(Debug, Clone)]
pub(super) struct ProgramLayer<'a> {
    data: &'a [u8],
    /// Of the first unit: a recording that was cut may begin anywhere.
    start: usize,
    /// Whether the first pack has no header any more, and whether that is still to be told.
    lacks_pack: bool,
    tells_lost_pack: bool,
    /// Video between damaged headers, whose packet cannot be read.
    headless: Option<Range<usize>>,
    last_video: Option<u8>,
    position: usize,
    kinds: BTreeMap<u32, Kind>,
    order: Vec<u32>,
    #[cfg(feature = "rewrite")]
    stream_map: &'a [u8],
    cancel: Cancel,
}

impl<'a> ProgramLayer<'a> {
    pub(super) fn new(data: &'a [u8], cancel: &Cancel) -> Self {
        let start = program_stream_start(data).unwrap_or(0);
        Self {
            data,
            start,
            lacks_pack: has_lost_first_pack(data),
            tells_lost_pack: false,
            headless: None,
            last_video: None,
            position: start,
            kinds: BTreeMap::new(),
            order: Vec::new(),
            #[cfg(feature = "rewrite")]
            stream_map: &[],
            cancel: cancel.clone(),
        }
    }

    /// Goes to the next start code of a pack or packet, at least one byte on.
    fn resync(&mut self) {
        let from = self.position + 1;
        let next = occurrences(self.data, from, START_CODE, &self.cancel).find(|found| {
            let code = self.data.get(found + START_CODE.len());
            code.is_some_and(|&code| code == PACK || (FIRST_AUDIO..=LAST_VIDEO).contains(&code) || code == PRIVATE)
        });
        let skipped = self.position..next.unwrap_or(self.data.len());
        self.headless = self.video_in(skipped.clone());
        self.position = skipped.end;
    }

    /// The part of these bytes that begins with a start code of coded video.
    fn video_in(&self, range: Range<usize>) -> Option<Range<usize>> {
        const PICTURE: u8 = 0;
        const SEQUENCE: u8 = 0xB3;
        const GROUP: u8 = 0xB8;
        let skipped = self.data.get(..range.end)?;
        let mut codes = occurrences(skipped, range.start, START_CODE, &self.cancel);
        let is_video = |found: &usize| {
            let code = skipped.get(found + START_CODE.len());
            code.is_some_and(|&code| matches!(code, PICTURE | SEQUENCE | GROUP))
        };
        codes.find(is_video).map(|start| start..range.end)
    }

    fn take_headless(&mut self) -> Option<Piece<'a>> {
        let range = self.headless.take()?;
        let data = self.data.get(range.clone())?;
        let is_mpeg = |kind: &Kind| matches!(kind, Kind::Video(VideoCodec::Mpeg1 | VideoCodec::Mpeg2));
        let id = if let Some(id) = self.last_video {
            u32::from(id)
        } else {
            let codec = codec_of_stream(data)?;
            let id = u32::from(self.next_video(range.end)?);
            self.register(id, || Kind::Video(codec));
            id
        };
        self.kinds.get(&id).filter(|kind| is_mpeg(kind))?;
        Some(Piece {
            stream: id,
            is_start: false,
            data,
            offset: range.start as u64,
            restart: range.start as u64,
            follows_gap: false,
            is_headless: true,
        })
    }

    /// Number of the stream that the first packet of video behind this position belongs to.
    fn next_video(&self, position: usize) -> Option<u8> {
        let searched = self.data.get(..self.data.len().min(position + MAP_SEARCH))?;
        let mut codes = occurrences(searched, position, START_CODE, &self.cancel);
        codes.find_map(|found| {
            let code = *self.data.get(found + START_CODE.len())?;
            (FIRST_VIDEO..=LAST_VIDEO).contains(&code).then_some(code)
        })
    }

    fn register(&mut self, id: u32, kind: impl FnOnce() -> Kind) {
        self.kinds.entry(id).or_insert_with(|| {
            self.order.push(id);
            kind()
        });
    }
}

fn sound_kind(payload: &[u8]) -> Kind {
    Kind::Audio(if Announced::is_adts(payload) {
        AudioCodec::AacStream
    } else {
        AudioCodec::MpegStream
    })
}

/// The codec that the next stream map names for the video with the code `id`.
fn mapped_codec(data: &[u8], id: u8, cancel: &Cancel) -> Option<VideoCodec> {
    let data = data.get(..MAP_SEARCH).unwrap_or(data);
    occurrences(data, 0, &[0, 0, 1, STREAM_MAP], cancel).find_map(|found| {
        let size = data.get(found + PREFIX - 2..)?.first_chunk::<2>()?;
        let packet = data.get(found..found + PREFIX + usize::from(u16::from_be_bytes(*size)))?;
        (pes::checksum(packet) == 0).then(|| codec_of_map(packet, id)).flatten()
    })
}

fn codec_of_map(packet: &[u8], id: u8) -> Option<VideoCodec> {
    let (packet, _checksum) = packet.split_last_chunk::<4>()?;
    let (size, rest) = packet.get(PREFIX + 2..)?.split_first_chunk::<2>()?;
    let mut entries = rest.get(usize::from(u16::from_be_bytes(*size)) + 2..)?;
    while let [stream_type, stream, high, low, rest @ ..] = entries {
        if *stream == id {
            return match stream_type {
                0x10 => Some(VideoCodec::Mpeg4Part2),
                0x1B => Some(VideoCodec::H264),
                0x24 => Some(VideoCodec::Hevc),
                _ => None,
            };
        }
        entries = rest.get(usize::from(u16::from_be_bytes([*high, *low]))..)?;
    }
    None
}

impl<'a> Layer<'a> for ProgramLayer<'a> {
    fn boxed_clone(&self) -> Box<dyn Layer<'a> + Send + 'a> {
        Box::new(self.clone())
    }

    fn next(&mut self) -> Option<Result<Piece<'a>>> {
        if std::mem::take(&mut self.tells_lost_pack) {
            return Some(Err(Error::Malformed {
                what: "program stream: the first pack has no header",
                offset: 0,
            }));
        }
        if let Some(piece) = self.take_headless() {
            return Some(Ok(piece));
        }
        loop {
            let rest = self.data.get(self.position..)?;
            let offset = self.position as u64;
            // zeros between packets and behind the last one are padding, and so are ones where a new sector begins with the next packet
            let ones = rest.iter().take_while(|&&byte| byte == FILLER).count();
            if ones > 0 && (ones == rest.len() || rest.get(ones..).is_some_and(|next| next.starts_with(START_CODE))) {
                self.position += ones;
                continue;
            }
            let zeros = rest.iter().take_while(|&&byte| byte == 0).count();
            if zeros == rest.len() {
                return None;
            }
            if zeros > START_CODE.len() - 1 {
                self.position += zeros - (START_CODE.len() - 1);
                continue;
            }
            let code = match *rest {
                [0, 0, 1, code, ..] if code >= FIRST_STREAM => code,
                _ => {
                    self.resync();
                    return Some(Err(Error::Malformed {
                        what: "program stream: packets do not follow each other",
                        offset,
                    }));
                }
            };
            match code {
                PROGRAM_END => {
                    self.position += START_CODE.len() + 1;
                    continue;
                }
                PACK => {
                    if let Some(size) = pack_size(rest) {
                        self.position += size;
                        continue;
                    }
                    self.resync();
                    return Some(Err(Error::Malformed {
                        what: "pack header",
                        offset,
                    }));
                }
                _ => {}
            }
            let Some(&[high, low]) = rest.get(PREFIX - 2..).and_then(<[u8]>::first_chunk::<2>) else {
                self.position = self.data.len();
                return Some(Err(Error::Truncated {
                    what: "PES packet",
                    offset,
                }));
            };
            let end = PREFIX + usize::from(u16::from_be_bytes([high, low]));
            let Some(packet) = rest.get(..end) else {
                self.resync();
                return Some(Err(Error::Truncated {
                    what: "PES packet",
                    offset,
                }));
            };
            let payload = || match pes::parse(packet, offset) {
                Ok(Some(header)) => packet.get(header.size..).unwrap_or_default(),
                _ => &[],
            };
            let id = match code {
                FIRST_VIDEO..=LAST_VIDEO => {
                    self.last_video = Some(code);
                    let (data, cancel) = (rest, self.cancel.clone());
                    self.register(u32::from(code), || {
                        let codec = codec_of_stream(payload()).or_else(|| mapped_codec(data, code, &cancel));
                        Kind::Video(codec.unwrap_or(VideoCodec::Mpeg2))
                    });
                    u32::from(code)
                }
                FIRST_AUDIO..=LAST_AUDIO => {
                    self.register(u32::from(code), || sound_kind(payload()));
                    u32::from(code)
                }
                PRIVATE => {
                    let kind = payload().first().copied().unwrap_or(0);
                    let id = u32::from(PRIVATE) << 8 | u32::from(kind);
                    self.register(id, || {
                        if PRIVATE_AC3.contains(&kind) {
                            Kind::Audio(AudioCodec::Ac3Dvd)
                        } else if PRIVATE_AUDIO.contains(&kind) {
                            Kind::Audio(AudioCodec::Other)
                        } else {
                            Kind::Other
                        }
                    });
                    id
                }
                _ => {
                    #[cfg(feature = "rewrite")]
                    if code == STREAM_MAP && pes::checksum(packet) == 0 {
                        self.stream_map = packet;
                    }
                    self.position += end;
                    continue;
                }
            };
            self.position += end;
            return Some(Ok(Piece {
                stream: id,
                is_start: true,
                data: packet,
                offset,
                restart: offset,
                follows_gap: false,
                is_headless: false,
            }));
        }
    }

    fn streams(&self) -> Vec<(u32, Kind)> {
        let kinds = self.order.iter().filter_map(|id| Some((*id, *self.kinds.get(id)?)));
        kinds.collect()
    }

    #[cfg(feature = "rewrite")]
    fn writer(&self, _dropped: &[u32]) -> Box<dyn super::writer::Writer + Send> {
        Box::new(super::writer::ProgramWriter::new(self.stream_map))
    }

    fn position(&self) -> usize {
        self.position
    }

    fn go_to(&mut self, position: usize) {
        self.tells_lost_pack = self.lacks_pack && position == 0;
        self.last_video = None;
        self.position = position.max(self.start);
        let position = self.position;
        if position == self.start && self.lacks_pack {
            self.headless = self.video_in(0..self.start);
            return;
        }
        self.headless = None;
        let is_packet = |rest: &[u8]| matches!(rest, [0, 0, 1, code, ..] if *code >= FIRST_STREAM);
        if !self.data.get(position..).is_some_and(is_packet) {
            self.resync();
        }
    }
}

/// Whether a program stream lost the header of its first pack: every sector but the first begins with a unit. In a
/// stream that was cut anywhere the sectors begin beside the start of the file.
fn has_lost_first_pack(data: &[u8]) -> bool {
    /// Of DVDs and files, and of video CDs.
    const SECTORS: [usize; 2] = [2048, 2324];
    const SECTORS_REQUIRED: usize = 4;
    let is_unit = |place: usize| data.get(place..).is_some_and(|rest| program_unit_size(rest).is_some());
    let fills = |sector: &usize| (1..=SECTORS_REQUIRED).all(|count| is_unit(count * sector));
    !is_unit(0) && SECTORS.iter().any(fills)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::PACK_START_CODE;

    #[test]
    fn a_lost_header_of_a_pack_is_told_from_a_cut() {
        const HEADER: usize = 14;
        const DISTANCE: usize = 2048;
        let mut sector = PACK_START_CODE.to_vec();
        sector.extend([0x44, 0, 4, 0, 4, 1, 0, 0, 3, 0xF8, 0, 0, 1, 0xE0]);
        let length = DISTANCE - HEADER - 6;
        sector.extend((length as u16).to_be_bytes());
        sector.resize(DISTANCE, 0xFF);
        let mut data = sector.repeat(6);
        assert!(!has_lost_first_pack(&data));
        assert_eq!(program_stream_start(&data[1..]), Some(HEADER - 1));
        assert!(!has_lost_first_pack(&data[1..]));
        data[..HEADER].fill(9);
        assert_eq!(program_stream_start(&data), Some(HEADER));
        assert!(has_lost_first_pack(&data));
    }

    #[test]
    fn a_stream_with_few_packs_begins_at_its_first_packet() {
        const JUNK: usize = 40;
        let packet = [0, 0, 1, 0xE0, 0, 3, 0x80, 0, 0];
        let data = |count: usize| [&[9; JUNK][..], &packet.repeat(count)].concat();
        assert_eq!(program_stream_start(&data(100)), Some(JUNK));
        assert_eq!(program_stream_start(&data(20)), None, "too few to be sure");
    }

    const MAP_OF_MPEG4: [u8; 24] = [
        0, 0, 1, 0xBC, 0, 0x12, 0xE0, 0xFF, 0, 0, 0, 8, 0x10, 0xE0, 0, 0, 3, 0xC0, 0, 0, 0xF7, 0x34, 0xAB, 0x67,
    ];

    #[test]
    fn a_later_stream_map_names_the_codec_of_the_first_pictures() {
        let slice_of_a_picture = [0, 0, 1, 0xE0, 0, 7, 0x80, 0, 0, 0x11, 0x81, 0x6B, 0xC0];
        let kind = |data: &[u8]| {
            let mut layer = ProgramLayer::new(data, &Cancel::default());
            layer.next().unwrap().unwrap();
            layer.streams()
        };
        let video = |codec| vec![(0xE0, Kind::Video(codec))];
        let mut data = [&slice_of_a_picture[..], &MAP_OF_MPEG4].concat();
        assert_eq!(kind(&data), video(VideoCodec::Mpeg4Part2));
        *data.last_mut().unwrap() ^= 1;
        assert_eq!(kind(&data), video(VideoCodec::Mpeg2), "the checksum is wrong");
    }
}
