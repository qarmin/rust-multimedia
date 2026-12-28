//! ID3v2 of the versions 2.2, 2.3 and 2.4. A tag keeps its version when it is written.

use super::{
    Field, Picture, TagFormat, TagKey,
    data::{MAX_ITEMS, MAX_TEXT, Parts, Shared, retain},
    genres::genre_text,
    id3_text::{Encoding, decode, encode, split_text},
    store::{TagStore, push_field},
    text::{from_latin1, until_zero},
};
use crate::{
    control::{Cancel, PIECE_BYTES},
    error::{Error, Result},
    problem::{Problem, ProblemKind, Problems},
};

pub(crate) const HEADER_BYTES: usize = 10;
const UNSYNCHRONISED: u8 = 0x80;
const EXTENDED_HEADER: u8 = 0x40;
const HAS_FOOTER: u8 = 0x10;
/// Flags of a frame in version 2.4.
const FRAME_HAS_LENGTH: u16 = 1;
const FRAME_UNSYNCHRONISED: u16 = 2;
/// Compressed, encrypted or grouped, which puts more in front of the content.
const FRAME_CODED_4: u16 = 0x4c;
const FRAME_CODED_3: u16 = 0xe0;
/// Room for later changes behind a tag that is written anew.
const PADDING: usize = 1024;
const MAX_BODY: usize = (1 << 28) - 1;
const COMMENT: [u8; 4] = *b"COMM";
const LYRICS: [u8; 4] = *b"USLT";
const CUSTOM: [u8; 4] = *b"TXXX";
const CUSTOM_LINK: [u8; 4] = *b"WXXX";
const PICTURE: [u8; 4] = *b"APIC";
const DATE: [u8; 4] = *b"TDRC";
/// Year and day with month of version 2.3.
const YEAR: [u8; 4] = *b"TYER";
const DAY: [u8; 4] = *b"TDAT";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Version {
    V2,
    V3,
    V4,
}

#[derive(Debug, Clone)]
struct Frame {
    /// Names of version 2.2 have three letters and a zero.
    id: [u8; 4],
    flags: u16,
    body: Shared,
}

#[derive(Debug, Clone)]
pub(super) struct Id3v2 {
    version: Version,
    frames: Vec<Frame>,
}

/// Names of version 2.2 and what became of them.
#[rustfmt::skip]
const OLD_IDS: [([u8; 4], [u8; 4]); 31] = [
    (*b"TT1\0", *b"TIT1"), (*b"TT2\0", *b"TIT2"), (*b"TT3\0", *b"TIT3"), (*b"TP1\0", *b"TPE1"), (*b"TP2\0", *b"TPE2"),
    (*b"TP3\0", *b"TPE3"), (*b"TP4\0", *b"TPE4"), (*b"TAL\0", *b"TALB"), (*b"TCM\0", *b"TCOM"), (*b"TCO\0", *b"TCON"),
    (*b"TYE\0", YEAR), (*b"TDA\0", DAY), (*b"TRK\0", *b"TRCK"), (*b"TPA\0", *b"TPOS"), (*b"COM\0", COMMENT),
    (*b"ULT\0", LYRICS), (*b"TBP\0", *b"TBPM"), (*b"TRC\0", *b"TSRC"), (*b"TCR\0", *b"TCOP"), (*b"TPB\0", *b"TPUB"),
    (*b"TLA\0", *b"TLAN"), (*b"TSS\0", *b"TSSE"), (*b"TEN\0", *b"TENC"), (*b"TCP\0", *b"TCMP"), (*b"TST\0", *b"TSOT"),
    (*b"TSP\0", *b"TSOP"), (*b"TSA\0", *b"TSOA"), (*b"TS2\0", *b"TSO2"), (*b"TSC\0", *b"TSOC"), (*b"TXX\0", CUSTOM),
    (*b"PIC\0", PICTURE),
];

fn new_id(id: [u8; 4]) -> [u8; 4] {
    OLD_IDS.iter().find(|(old, _)| *old == id).map_or(id, |(_, new)| *new)
}

fn old_id(id: [u8; 4]) -> Option<[u8; 4]> {
    OLD_IDS.iter().find(|(_, new)| *new == id).map(|(old, _)| *old)
}

/// Undoes the zeros that keep a tag from looking like sound.
fn synchronise(data: &[u8], cancel: &Cancel) -> Result<Shared> {
    let mut last = 0;
    let mut plain = Vec::with_capacity(data.len());
    for piece in data.chunks(PIECE_BYTES) {
        cancel.check()?;
        plain.extend(piece.iter().filter_map(|&byte| {
            let is_stuffing = last == u8::MAX && byte == 0;
            last = byte;
            (!is_stuffing).then_some(byte)
        }));
    }
    Ok(plain.into())
}

/// Seven bits in each byte.
fn from_seven_bits(bytes: [u8; 4]) -> usize {
    bytes.iter().fold(0, |size, &byte| size << 7 | usize::from(byte & 0x7f))
}

fn to_seven_bits(size: usize) -> [u8; 4] {
    [21, 14, 7, 0].map(|shift| (size >> shift & 0x7f) as u8)
}

impl Default for Id3v2 {
    fn default() -> Self {
        Self {
            version: Version::V4,
            frames: Vec::new(),
        }
    }
}

impl Id3v2 {
    /// The whole tag with its header. A broken frame ends it, which becomes a problem.
    pub(super) fn parse(whole: &Shared, offset: u64, problems: &mut Problems, cancel: &Cancel) -> Result<Self> {
        let damaged = || Error::damaged("an ID3v2 tag is broken", offset);
        let (header, body) = whole.bytes().split_first_chunk::<HEADER_BYTES>().ok_or_else(damaged)?;
        let &[_, _, _, major, _, flags, ..] = header;
        let version = match major {
            2 => Version::V2,
            3 => Version::V3,
            4 => Version::V4,
            _ => return Err(Error::unsupported(format!("ID3v2 of version 2.{major}")).at_offset(offset)),
        };
        let body = if version == Version::V4 && flags & HAS_FOOTER != 0 {
            body.get(..body.len().saturating_sub(HEADER_BYTES)).unwrap_or(body)
        } else {
            body
        };
        let plain = if flags & UNSYNCHRONISED != 0 && version != Version::V4 {
            synchronise(body, cancel)?
        } else {
            whole.part(body)
        };
        let mut rest = plain.bytes();
        if flags & EXTENDED_HEADER != 0 && version != Version::V2 {
            let &size = rest.first_chunk().ok_or_else(damaged)?;
            let bytes = if version == Version::V4 {
                from_seven_bits(size)
            } else {
                (u32::from_be_bytes(size) as usize).saturating_add(size.len())
            };
            rest = rest.get(bytes..).ok_or_else(damaged)?;
        }
        let mut frames = Vec::new();
        while rest.first().is_some_and(|&byte| byte != 0) {
            cancel.check()?;
            let read = if frames.len() < MAX_ITEMS {
                read_frame(version, &plain, rest, cancel)?
            } else {
                None
            };
            let Some((frame, behind)) = read else {
                problems.push(Problem::new(
                    ProblemKind::Tag,
                    &Error::damaged("a frame of an ID3v2 tag is broken", offset),
                ));
                break;
            };
            frames.push(frame);
            rest = behind;
        }
        Ok(Self { version, frames })
    }

    /// Nothing when there are no frames. A tag that fits into `room` fills it.
    pub(super) fn render(&self, room: usize) -> Result<Parts> {
        if self.frames.is_empty() {
            return Ok(Parts::default());
        }
        let major = match self.version {
            Version::V2 => 2,
            Version::V3 => 3,
            Version::V4 => 4,
        };
        let mut content = Parts::default();
        for frame in &self.frames {
            let size = frame.body.bytes().len();
            match self.version {
                Version::V2 => {
                    let [_, sizes @ ..] = (size as u32).to_be_bytes();
                    let [a, b, c, _] = frame.id;
                    content.push(&[a, b, c]);
                    content.push(&sizes);
                }
                Version::V3 | Version::V4 => {
                    content.push(&frame.id);
                    content.push(&if self.version == Version::V4 {
                        to_seven_bits(size)
                    } else {
                        (size as u32).to_be_bytes()
                    });
                    content.push(&frame.flags.to_be_bytes());
                }
            }
            content.push_shared(&frame.body);
        }
        let used = content.len() + HEADER_BYTES;
        let bytes = if used <= room { room } else { used + PADDING };
        let body = bytes - HEADER_BYTES;
        if body > MAX_BODY {
            return Err(Error::limit("the size of an ID3v2 tag", MAX_BODY));
        }
        let mut data = Parts::default();
        data.push(&[b'I', b'D', b'3', major, 0, 0]);
        data.push(&to_seven_bits(body));
        data.append(&content);
        data.push_zeros(bytes - used);
        Ok(data)
    }

    fn is_plain(&self, frame: &Frame) -> bool {
        frame.flags
            & match self.version {
                Version::V2 => 0,
                Version::V3 => FRAME_CODED_3,
                Version::V4 => FRAME_CODED_4,
            }
            == 0
    }

    fn push(&mut self, id: [u8; 4], body: Vec<u8>) {
        let id = if self.version == Version::V2 {
            // What the old version has no name for becomes a custom field in `add`.
            let Some(id) = old_id(id) else { return };
            id
        } else {
            id
        };
        self.frames.push(Frame {
            id,
            flags: 0,
            body: body.into(),
        });
    }

    fn encoding(&self, text: &str) -> Encoding {
        Encoding::for_text(text, self.version == Version::V4)
    }

    fn has_id(&self, id: [u8; 4]) -> bool {
        self.version != Version::V2 || old_id(id).is_some()
    }

    fn add_date(&mut self, value: &str) {
        if self.version == Version::V4 {
            self.push(DATE, encode(self.encoding(value), &[value], true));
            return;
        }
        let mut parts = value.split('-');
        let year = parts.next().unwrap_or_default();
        self.push(YEAR, encode(self.encoding(year), &[year], true));
        if let (Some(month), Some(day)) = (parts.next(), parts.next().and_then(|day| day.get(..2))) {
            let date = format!("{day}{month}");
            self.push(DAY, encode(self.encoding(&date), &[date.as_str()], true));
        }
    }
}

/// The first frame of `data`, a part of `whole`, and what is behind it.
fn read_frame<'d>(
    version: Version,
    whole: &Shared,
    data: &'d [u8],
    cancel: &Cancel,
) -> Result<Option<(Frame, &'d [u8])>> {
    let Some((id, mut flags, mut body, rest)) = split_frame(version, data) else {
        return Ok(None);
    };
    let mut is_stuffed = false;
    if version == Version::V4 && flags & FRAME_CODED_4 == 0 {
        if flags & FRAME_HAS_LENGTH != 0 {
            let Some(behind) = body.get(4..) else {
                return Ok(None);
            };
            body = behind;
        }
        is_stuffed = flags & FRAME_UNSYNCHRONISED != 0;
        flags &= !(FRAME_HAS_LENGTH | FRAME_UNSYNCHRONISED);
    }
    let body = if is_stuffed {
        synchronise(body, cancel)?
    } else {
        whole.part(body)
    };
    Ok(Some((Frame { id, flags, body }, rest)))
}

type RawFrame<'d> = ([u8; 4], u16, &'d [u8], &'d [u8]);

/// Name, flags and body of a frame, and what is behind it.
fn split_frame(version: Version, data: &[u8]) -> Option<RawFrame<'_>> {
    let is_id = |id: &[u8]| id.iter().all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit());
    if version == Version::V2 {
        let (&[a, b, c, s2, s1, s0], rest) = data.split_first_chunk()?;
        let (body, rest) = rest.split_at_checked(u32::from_be_bytes([0, s2, s1, s0]) as usize)?;
        return is_id(&[a, b, c]).then_some(([a, b, c, 0], 0, body, rest));
    }
    let (&id, rest) = data.split_first_chunk::<4>()?;
    let (&size, rest) = rest.split_first_chunk::<4>()?;
    let (&flags, rest) = rest.split_first_chunk::<2>()?;
    if !is_id(&id) {
        return None;
    }
    let flags = u16::from_be_bytes(flags);
    let ends_well = |size: usize| {
        let behind = rest.get(size..)?;
        let is_end = behind.first().is_none_or(|&byte| byte == 0) || behind.get(..4).is_some_and(is_id);
        is_end.then_some(size)
    };
    let plain = u32::from_be_bytes(size) as usize;
    let size = if version == Version::V4 {
        // Some versions of iTunes wrote plain sizes.
        let right = from_seven_bits(size);
        ends_well(right).or_else(|| ends_well(plain)).unwrap_or(right)
    } else {
        plain
    };
    let (body, rest) = rest.split_at_checked(size)?;
    Some((id, flags, body, rest))
}

/// A frame with a description in front of its text; `skipped` bytes of language stand before it.
fn described(body: &[u8], skipped: usize, cancel: &Cancel) -> Result<Option<(String, String)>> {
    let Some((encoding, rest)) = encoded(body) else {
        return Ok(None);
    };
    let Some(rest) = rest.get(skipped..) else {
        return Ok(None);
    };
    let (description, text) = split_text(encoding, rest);
    let text = decode(encoding, text, cancel)?.into_iter().next().unwrap_or_default();
    Ok(Some((decode(encoding, description, cancel)?.concat(), text)))
}

fn encoded(body: &[u8]) -> Option<(Encoding, &[u8])> {
    let (&encoding, rest) = body.split_first()?;
    Some((Encoding::of_byte(encoding), rest))
}

const LANGUAGE_BYTES: usize = 3;

/// The field that a frame holds, with its values.
fn read_field(id: [u8; 4], body: &[u8], cancel: &Cancel) -> Result<Option<(TagKey, Vec<String>)>> {
    if body.len() > MAX_TEXT {
        return Ok(None);
    }
    let field = match id {
        COMMENT | LYRICS => {
            let Some((description, text)) = described(body, LANGUAGE_BYTES, cancel)? else {
                return Ok(None);
            };
            let key = match id {
                LYRICS => TagKey::Lyrics,
                _ if description.is_empty() => TagKey::Comment,
                _ => TagKey::Custom(description),
            };
            (key, vec![text])
        }
        CUSTOM | CUSTOM_LINK | [b'T', ..] => {
            let Some((encoding, rest)) = encoded(body) else {
                return Ok(None);
            };
            if id == CUSTOM || id == CUSTOM_LINK {
                let (name, value) = split_text(encoding, rest);
                let name = decode(encoding, name, cancel)?.concat();
                if id == CUSTOM {
                    (TagKey::of_name(&name), decode(encoding, value, cancel)?)
                } else {
                    (TagKey::Custom(name), vec![from_latin1(until_zero(value))])
                }
            } else {
                let mut values = decode(encoding, rest, cancel)?;
                let key = match id {
                    YEAR => Some(TagKey::Date),
                    id => TagKey::find(|names| names.id3 == Some(id)),
                };
                let key = key.unwrap_or_else(|| TagKey::Custom(from_latin1(until_zero(&id))));
                if key == TagKey::Genre {
                    values = values.iter().map(|value| genre_text(value)).collect();
                }
                (key, values)
            }
        }
        [b'W', ..] => (
            TagKey::Custom(from_latin1(until_zero(&id))),
            vec![from_latin1(until_zero(body))],
        ),
        _ => return Ok(None),
    };
    Ok(Some(field))
}

/// Mime type, kind, description and data of a picture.
fn split_picture(version: Version, body: &[u8]) -> Option<(String, u8, (Encoding, &[u8]), &[u8])> {
    let (encoding, rest) = encoded(body)?;
    let (mime, rest) = if version == Version::V2 {
        let (format, rest) = rest.split_first_chunk::<3>()?;
        let mime = if format == b"PNG" { "image/png" } else { "image/jpeg" };
        (mime.to_owned(), rest)
    } else {
        let mime = until_zero(rest);
        (from_latin1(mime), rest.get(mime.len() + 1..)?)
    };
    let (&kind, rest) = rest.split_first()?;
    let (description, data) = split_text(encoding, rest);
    Some((mime, kind, (encoding, description), data))
}

impl TagStore for Id3v2 {
    fn format(&self) -> TagFormat {
        TagFormat::Id3v2
    }

    fn fields(&self, cancel: &Cancel) -> Result<Vec<Field>> {
        let mut fields = Vec::new();
        let mut day = None;
        for frame in self.frames.iter().filter(|frame| self.is_plain(frame)) {
            let id = new_id(frame.id);
            let Some((key, values)) = read_field(id, frame.body.bytes(), cancel)? else {
                continue;
            };
            if id == DAY {
                day = values.into_iter().next();
                continue;
            }
            for value in values {
                cancel.check()?;
                push_field(&mut fields, key.clone(), &from_latin1(until_zero(&frame.id)), value);
            }
        }
        if let Some((day, month)) = day.as_deref().and_then(|day| day.split_at_checked(2))
            && let Some(date) = fields.iter_mut().find(|field| field.key == TagKey::Date)
            && date.value.len() == 4
        {
            date.value = format!("{}-{month}-{day}", date.value);
        }
        Ok(fields)
    }

    fn pictures(&self, cancel: &Cancel) -> Result<Vec<Picture>> {
        let is_picture = |frame: &&Frame| self.is_plain(frame) && new_id(frame.id) == PICTURE;
        let mut pictures = Vec::new();
        for frame in self.frames.iter().filter(is_picture) {
            if let Some((mime, kind, (encoding, description), data)) = split_picture(self.version, frame.body.bytes()) {
                pictures.push(Picture {
                    kind,
                    mime,
                    description: decode(encoding, description, cancel)?.concat(),
                    data: cancel.copy_of(data)?,
                });
            }
        }
        Ok(pictures)
    }

    fn remove(&mut self, key: &TagKey, cancel: &Cancel) -> Result<()> {
        let is_date = *key == TagKey::Date;
        retain(&mut self.frames, cancel, |frame| {
            let id = new_id(frame.id);
            if is_date && id == DAY {
                return Ok(false);
            }
            let field = read_field(id, frame.body.bytes(), cancel)?;
            Ok(field.is_none_or(|(found, _)| !found.is_same(key)))
        })
    }

    fn add(&mut self, key: &TagKey, values: &[String]) {
        let joined;
        // Only version 2.4 has a way to write several values.
        let texts: Vec<&str> = if self.version == Version::V4 {
            values.iter().map(String::as_str).collect()
        } else {
            joined = values.join("/");
            vec![joined.as_str()]
        };
        let all = texts.concat();
        let id = key
            .names()
            .and_then(|names| names.id3)
            .filter(|&id| self.has_id(id) || id == DATE);
        match id {
            Some(DATE) => self.add_date(texts.first().copied().unwrap_or_default()),
            Some(id @ (COMMENT | LYRICS)) => {
                for text in texts {
                    let encoding = self.encoding(text);
                    let mut body = vec![encoding as u8];
                    body.extend(b"und");
                    body.extend(encoding.terminated(""));
                    body.extend(encoding.bytes(text));
                    self.push(id, body);
                }
            }
            Some(id) => self.push(id, encode(self.encoding(&all), &texts, true)),
            None => {
                let name = key.to_string();
                let encoding = self.encoding(&format!("{name}{all}"));
                let mut body = vec![encoding as u8];
                body.extend(encoding.terminated(&name));
                body.extend(encode(encoding, &texts, false));
                self.push(CUSTOM, body);
            }
        }
    }

    fn set_pictures(&mut self, pictures: &[Picture], cancel: &Cancel) -> Result<()> {
        self.frames.retain(|frame| new_id(frame.id) != PICTURE);
        for picture in pictures {
            let encoding = self.encoding(&picture.description);
            let mut body = vec![encoding as u8];
            if self.version == Version::V2 {
                body.extend(if picture.mime == "image/png" { b"PNG" } else { b"JPG" });
            } else {
                body.extend_from_slice(picture.mime.as_bytes());
                body.push(0);
            }
            body.push(picture.kind);
            body.extend(encoding.terminated(&picture.description));
            body.reserve_exact(picture.data.len());
            cancel.copy(&picture.data, &mut body)?;
            self.push(PICTURE, body);
        }
        Ok(())
    }

    fn clear(&mut self) {
        self.frames.clear();
    }
}
