//! ID3v2 of the versions 2.2, 2.3 and 2.4. A tag keeps its version when it is written.

mod named;

use super::{
    Chapter, Field, Picture, TagFormat, TagKey,
    cue_sheet::{self, Fate},
    data::{MAX_ITEMS, MAX_TEXT, Parts, Shared, retain},
    free_names::{FreeName, ORIGINAL_DATE},
    genres::genre_texts,
    id3_frame::{Frame, Version, from_seven_bits, push_frame, read_frame, synchronise, to_seven_bits},
    id3_people::{ALL_PEOPLE, FILE_ID, is_people, people_of, recording_id},
    id3_text::{Encoding, decode, encode, split_text},
    id3_timed::{CHAPTER, CHAPTER_LIST, FrameLength, chapter, chapter_frames, synchronised_body, synchronised_lyrics},
    store::{TagStore, push_field},
    text::{from_latin1, until_zero},
};
use crate::{
    control::Cancel,
    error::{Error, Result},
    problem::{Problem, ProblemKind, Problems},
};

const HEADER_BYTES: usize = 10;
const UNSYNCHRONISED: u8 = 0x80;
const EXTENDED_HEADER: u8 = 0x40;
const HAS_FOOTER: u8 = 0x10;
/// Room for later changes behind a tag that is written anew.
const PADDING: usize = 1024;
const MAX_BODY: usize = (1 << 28) - 1;
const COMMENT: [u8; 4] = *b"COMM";
const LYRICS: [u8; 4] = *b"USLT";
const SYNCHRONISED_LYRICS: [u8; 4] = *b"SYLT";
const RATING: [u8; 4] = *b"POPM";
const PLAY_COUNT: [u8; 4] = *b"PCNT";
const CUSTOM: [u8; 4] = *b"TXXX";
const CUSTOM_LINK: [u8; 4] = *b"WXXX";
const PICTURE: [u8; 4] = *b"APIC";
const DATE: [u8; 4] = *b"TDRC";
/// Year and day with month of version 2.3.
const YEAR: [u8; 4] = *b"TYER";
const DAY: [u8; 4] = *b"TDAT";
/// Year of the first release, of which version 2.4 tells the date.
const YEAR_RELEASED: [u8; 4] = *b"TORY";
const MOVEMENT_NAME: [u8; 4] = *b"MVNM";
const MOVEMENT: [u8; 4] = *b"MVIN";

#[derive(Debug, Clone)]
pub(super) struct Id3v2 {
    version: Version,
    frames: Vec<Frame>,
    /// It stands behind the sound, where only its footer tells of it.
    pub(super) is_behind: bool,
    /// What times that count frames of the sound need.
    pub(super) frame_length: Option<FrameLength>,
}

/// Names of version 2.2 and what became of them.
#[rustfmt::skip]
const OLD_IDS: [([u8; 4], [u8; 4]); 45] = [
    (*b"TT1\0", *b"TIT1"), (*b"TT2\0", *b"TIT2"), (*b"TT3\0", *b"TIT3"), (*b"TP1\0", *b"TPE1"), (*b"TP2\0", *b"TPE2"),
    (*b"TP3\0", *b"TPE3"), (*b"TP4\0", *b"TPE4"), (*b"TAL\0", *b"TALB"), (*b"TCM\0", *b"TCOM"), (*b"TCO\0", *b"TCON"),
    (*b"TYE\0", YEAR), (*b"TDA\0", DAY), (*b"TRK\0", *b"TRCK"), (*b"TPA\0", *b"TPOS"), (*b"COM\0", COMMENT),
    (*b"ULT\0", LYRICS), (*b"TBP\0", *b"TBPM"), (*b"TRC\0", *b"TSRC"), (*b"TCR\0", *b"TCOP"), (*b"TPB\0", *b"TPUB"),
    (*b"TLA\0", *b"TLAN"), (*b"TSS\0", *b"TSSE"), (*b"TEN\0", *b"TENC"), (*b"TCP\0", *b"TCMP"), (*b"TST\0", *b"TSOT"),
    (*b"TSP\0", *b"TSOP"), (*b"TSA\0", *b"TSOA"), (*b"TS2\0", *b"TSO2"), (*b"TSC\0", *b"TSOC"), (*b"TXX\0", CUSTOM),
    (*b"PIC\0", PICTURE), (*b"SLT\0", SYNCHRONISED_LYRICS), (*b"POP\0", RATING), (*b"CNT\0", PLAY_COUNT),
    (*b"TXT\0", *b"TEXT"), (*b"TOR\0", YEAR_RELEASED), (*b"TMT\0", *b"TMED"), (*b"TKE\0", *b"TKEY"), (*b"TOT\0", *b"TOAL"),
    (*b"TOA\0", *b"TOPE"), (*b"TOF\0", *b"TOFN"), (*b"IPL\0", ALL_PEOPLE), (*b"UFI\0", FILE_ID), (*b"WAR\0", *b"WOAR"),
    (*b"WCP\0", *b"WCOP"),
];

fn new_id(id: [u8; 4]) -> [u8; 4] {
    OLD_IDS.iter().find(|(old, _)| *old == id).map_or(id, |(_, new)| *new)
}

fn old_id(id: [u8; 4]) -> Option<[u8; 4]> {
    OLD_IDS.iter().find(|(_, new)| *new == id).map(|(old, _)| *old)
}

/// A tag that is found from its end, which has no room for later changes.
fn with_footer(major: u8, content: &Parts) -> Result<Parts> {
    if content.len() > MAX_BODY {
        return Err(Error::limit("the size of an ID3v2 tag", MAX_BODY));
    }
    let mut fields = vec![major, 0, HAS_FOOTER];
    fields.extend(to_seven_bits(content.len()));
    let mut data = Parts::default();
    data.push(b"ID3");
    data.push(&fields);
    data.append(content);
    data.push(b"3DI");
    data.push(&fields);
    Ok(data)
}

impl Default for Id3v2 {
    fn default() -> Self {
        Self {
            version: Version::V4,
            frames: Vec::new(),
            is_behind: false,
            frame_length: None,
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
        Ok(Self {
            version,
            frames,
            is_behind: false,
            frame_length: None,
        })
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
            push_frame(&mut content, self.version, frame);
        }
        if self.is_behind {
            return with_footer(major, &content);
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

    fn update_sheets(&mut self, chapters: &[Chapter], cancel: &Cancel) -> Result<()> {
        let key = TagKey::Custom(cue_sheet::FIELD.to_owned());
        let (mut sheets, mut has_changes) = (Vec::new(), false);
        for field in self.fields(cancel)?.into_iter().filter(|field| field.key.is_same(&key)) {
            let fate = cue_sheet::fate_of(&field.value, chapters, cancel)?;
            has_changes |= !matches!(fate, Fate::Kept);
            match fate {
                Fate::Kept => sheets.push(field.value),
                Fate::Removed => {}
                Fate::Replaced(new) => sheets.push(new),
            }
        }
        if has_changes {
            self.remove(&key, cancel)?;
            if !sheets.is_empty() {
                self.add(&key, &sheets);
            }
        }
        Ok(())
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
/// The names that other programs give to these fields in tags with free names.
const SYNCHRONISED_LYRICS_NAME: &str = "SYNCEDLYRICS";
const RATING_NAME: &str = "RATING";
const PLAY_COUNT_NAME: &str = "PLAYCOUNT";

/// The name that other tags have for the content of a frame, or its own one.
fn free_key(id: [u8; 4]) -> TagKey {
    FreeName::find(|free| free.id3 == Some(id))
        .map_or_else(|| TagKey::Custom(from_latin1(until_zero(&id))), FreeName::key)
}

/// The field that a frame holds, with its values. Lists of people hold several, see [`people_of`].
fn read_field(
    id: [u8; 4],
    body: &[u8],
    length: Option<FrameLength>,
    cancel: &Cancel,
) -> Result<Option<(TagKey, Vec<String>)>> {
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
        SYNCHRONISED_LYRICS => {
            let Some(lyrics) = synchronised_lyrics(body, length, cancel)? else {
                return Ok(None);
            };
            (TagKey::Custom(SYNCHRONISED_LYRICS_NAME.to_owned()), vec![lyrics])
        }
        RATING => {
            // Whose rating it is stands in front.
            let rest = body.get(until_zero(body).len() + 1..).unwrap_or_default();
            match rest.split_first() {
                Some((&rating, _)) if rating > 0 => (TagKey::Custom(RATING_NAME.to_owned()), vec![rating.to_string()]),
                Some((_, count)) => return Ok(play_count(count)),
                None => return Ok(None),
            }
        }
        PLAY_COUNT => return Ok(play_count(body)),
        FILE_ID => return Ok(recording_id(body)),
        CUSTOM | CUSTOM_LINK | MOVEMENT_NAME | MOVEMENT | [b'T', ..] => {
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
                    YEAR_RELEASED => Some(TagKey::Custom(ORIGINAL_DATE.to_owned())),
                    id => TagKey::find(|names| names.id3 == Some(id)),
                };
                let key = key.unwrap_or_else(|| free_key(id));
                if key == TagKey::Genre {
                    values = values.iter().flat_map(|value| genre_texts(value)).collect();
                }
                (key, values)
            }
        }
        [b'W', ..] => (free_key(id), vec![from_latin1(until_zero(body))]),
        _ => return Ok(None),
    };
    Ok(Some(field))
}

/// A number of any width.
fn play_count(bytes: &[u8]) -> Option<(TagKey, Vec<String>)> {
    let count = bytes.iter().fold(0_u64, |count, &byte| {
        count.saturating_mul(1 << u8::BITS).saturating_add(u64::from(byte))
    });
    (count > 0).then(|| (TagKey::Custom(PLAY_COUNT_NAME.to_owned()), vec![count.to_string()]))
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
        for frame in &self.frames {
            let id = new_id(frame.id);
            if id == PICTURE {
                continue;
            }
            let Some(content) = frame.content(self.version, cancel)? else {
                continue;
            };
            if is_people(id) {
                if content.len() <= MAX_TEXT {
                    for person in people_of(&content, cancel)? {
                        let (field, value) = person.field();
                        let key = TagKey::Custom(field.to_owned());
                        push_field(&mut fields, key, &from_latin1(until_zero(&frame.id)), value);
                    }
                }
                continue;
            }
            let Some((key, values)) = read_field(id, &content, self.frame_length, cancel)? else {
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
        let mut pictures = Vec::new();
        for frame in self.frames.iter().filter(|frame| new_id(frame.id) == PICTURE) {
            let content = frame.content(self.version, cancel)?;
            let parts = content
                .as_deref()
                .and_then(|content| split_picture(self.version, content));
            if let Some((mime, kind, (encoding, description), data)) = parts {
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

    fn chapters(&self, cancel: &Cancel) -> Result<Vec<Chapter>> {
        let mut chapters = Vec::new();
        for frame in self.frames.iter().filter(|frame| frame.id == CHAPTER) {
            cancel.check()?;
            let content = frame.content(self.version, cancel)?;
            if let Some(content) = content.filter(|content| content.len() <= MAX_TEXT)
                && let Some(chapter) = chapter(self.version, &content, cancel)?
            {
                chapters.push(chapter);
            }
        }
        chapters.sort_by_key(|chapter| chapter.start);
        Ok(chapters)
    }

    fn remove(&mut self, key: &TagKey, cancel: &Cancel) -> Result<()> {
        let is_date = *key == TagKey::Date;
        self.remove_people(key, cancel)?;
        let (version, length) = (self.version, self.frame_length);
        retain(&mut self.frames, cancel, |frame| {
            let id = new_id(frame.id);
            if is_date && id == DAY {
                return Ok(false);
            }
            let content = frame.content(version, cancel)?;
            // The name of most frames is enough to know what an encrypted one holds.
            let body = content.as_deref().unwrap_or_else(|| frame.body.bytes());
            let field = read_field(id, body, length, cancel)?;
            Ok(field.is_none_or(|(found, _)| !found.is_same(key)))
        })
    }

    fn add(&mut self, key: &TagKey, values: &[String]) {
        if key.is_same(&TagKey::Custom(SYNCHRONISED_LYRICS_NAME.to_owned())) {
            let body = |text: &String| synchronised_body(self.encoding(text), text);
            // What is no text of an LRC file stays a field with a free name.
            if let Some(bodies) = values.iter().map(body).collect::<Option<Vec<_>>>() {
                for body in bodies {
                    self.push(SYNCHRONISED_LYRICS, body);
                }
                return;
            }
        }
        let free = key.free();
        if free.is_some_and(|free| self.add_free(free, values)) {
            return;
        }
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
                let name = free.map_or_else(|| key.to_string(), |free| free.spelled().to_owned());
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

    fn set_chapters(&mut self, chapters: &[Chapter], cancel: &Cancel) -> Result<()> {
        self.frames.retain(|frame| !matches!(frame.id, CHAPTER | CHAPTER_LIST));
        if self.version != Version::V2 {
            self.frames.extend(chapter_frames(self.version, chapters, cancel)?);
        }
        self.update_sheets(chapters, cancel)
    }

    fn clear(&mut self) {
        self.frames.clear();
    }
}
