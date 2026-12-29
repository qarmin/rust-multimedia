//! Program streams of MPEG-2 (ISO/IEC 13818-1, section 2.5) and the system streams of MPEG-1 (ISO/IEC 11172-1), as in
//! VOB and MPG files.

use std::{collections::BTreeMap, ops::RangeInclusive};

use super::{
    Layer, Piece,
    announced::Announced,
    pes::{self, PREFIX, PRIVATE},
    stream::Kind,
};
use crate::{
    containers::units::START_CODE,
    error::{Error, Result},
    format::{codec_of_stream, pack_size, program_stream_start},
    limits::Cancel,
    media::{AudioCodec, VideoCodec},
    search::occurrences,
};

const PROGRAM_END: u8 = 0xB9;
const PACK: u8 = 0xBA;
/// Tells the codecs, which only streams with others than those of MPEG need.
#[cfg(feature = "rewrite")]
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

#[derive(Debug, Clone)]
pub(super) struct ProgramLayer<'a> {
    data: &'a [u8],
    /// Of the first pack: a recording that was cut may begin anywhere.
    start: usize,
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
        self.position = next.unwrap_or(self.data.len());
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

fn video_kind(payload: &[u8]) -> Kind {
    Kind::Video(codec_of_stream(payload).unwrap_or(VideoCodec::Mpeg2))
}

impl<'a> Layer<'a> for ProgramLayer<'a> {
    fn boxed_clone(&self) -> Box<dyn Layer<'a> + Send + 'a> {
        Box::new(self.clone())
    }

    fn next(&mut self) -> Option<Result<Piece<'a>>> {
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
                    self.register(u32::from(code), || video_kind(payload()));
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
        self.position = position.max(self.start);
        let position = self.position;
        let is_packet = |rest: &[u8]| matches!(rest, [0, 0, 1, code, ..] if *code >= FIRST_STREAM);
        if !self.data.get(position..).is_some_and(is_packet) {
            self.resync();
        }
    }
}
