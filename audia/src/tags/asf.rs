//! Tags of ASF: five short descriptions, and attributes with a name and a type, in one of three lists.

use std::time::Duration;

use super::{
    Chapter, Field, Picture, TagFormat, TagKey,
    data::{MAX_ITEMS, MAX_TEXT, Parts, Shared, retain},
    free_names::FreeName,
    store::{TagStore, push_field},
    text::from_utf16,
};
use crate::{
    bytes::ByteReader,
    control::Cancel,
    error::{Error, Result},
    media::Endian,
};

const DESCRIPTIONS: [&str; 5] = ["Title", "Author", "Copyright", "Description", "Rating"];
const PICTURE: &str = "WM/Picture";
const DISC: &str = "WM/PartOfSet";

const NANOSECONDS_PER_TICK: u64 = 100;

/// List of attributes. The first one is the best known, but its values are short and belong to the whole file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Home {
    Extended,
    Metadata,
    Library,
}

/// Type of the value of an attribute.
mod kind {
    pub(super) const TEXT: u16 = 0;
    pub(super) const BYTES: u16 = 1;
    pub(super) const BOOL: u16 = 2;
    pub(super) const U32: u16 = 3;
    pub(super) const U64: u16 = 4;
    pub(super) const U16: u16 = 5;
}

#[derive(Debug, Clone)]
struct Attribute {
    home: Home,
    language: u16,
    /// 0 for the whole file. The others tell how a stream was coded and are no tags.
    stream: u16,
    name: String,
    name_bytes: Shared,
    kind: u16,
    value: Shared,
}

#[derive(Debug, Clone, Default)]
pub(super) struct AsfTag {
    descriptions: [Shared; DESCRIPTIONS.len()],
    attributes: Vec<Attribute>,
    /// The object with marks, each a time and a name.
    pub(super) markers: Shared,
    /// What takes the place of all marks.
    new_chapters: Option<Vec<Chapter>>,
    /// What the times of the file are ahead of its sound.
    pub(super) preroll: Duration,
}

fn text_of(bytes: &[u8]) -> String {
    let mut text = from_utf16(bytes, Endian::Little);
    text.truncate(text.trim_end_matches('\0').len());
    text
}

fn to_bytes(text: &str) -> Vec<u8> {
    text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

fn is_short(bytes: &[u8]) -> bool {
    u16::try_from(bytes.len()).is_ok()
}

fn key_of(name: &str) -> TagKey {
    TagKey::find(|names| names.asf.is_some_and(|asf| asf.eq_ignore_ascii_case(name)))
        .or_else(|| {
            FreeName::find(|free| free.asf.is_some_and(|asf| asf.eq_ignore_ascii_case(name))).map(FreeName::key)
        })
        .unwrap_or_else(|| TagKey::of_name(name))
}

/// The start of the object with marks: a fixed name, the number of marks and the length of a name for the whole object, which stays empty.
const MARKERS_NAME: [u8; 16] = *b"\x20\xdb\xfe\x4c\xf6\x75\xcf\x11\x9c\x0f\0\xa0\xc9\x03\x49\xcb";

/// A mark that `split_marker` reads. Its place is that of the first packet, as ffmpeg writes it.
fn marker(chapter: &Chapter, preroll: Duration, first_packet: u64) -> Vec<u8> {
    /// Time of sending, flags and length of the title.
    const REST_BYTES: usize = 12;
    /// Every character has up to two units of two bytes, and the length of the mark is told with 16 bits.
    const MOST_CHARACTERS: usize = 16_000;
    let title: String = chapter.title.chars().take(MOST_CHARACTERS).collect();
    let title = to_bytes(&title);
    let ticks = chapter.start.saturating_add(preroll).as_nanos() / u128::from(NANOSECONDS_PER_TICK);
    let mut marker = first_packet.to_le_bytes().to_vec();
    marker.extend(u64::try_from(ticks).unwrap_or(u64::MAX).to_le_bytes());
    marker.extend(((REST_BYTES + title.len()) as u16).to_le_bytes());
    marker.extend([0; 8]);
    marker.extend((title.len() as u32 / 2).to_le_bytes());
    marker.extend(title);
    marker
}

/// The next mark and what follows it.
fn split_marker(data: &[u8], preroll: Duration) -> Option<(Chapter, &[u8])> {
    /// Place in the file, which the time makes needless.
    const PLACE_BYTES: usize = 8;
    /// Length of the rest, time of sending and flags.
    const MIDDLE_BYTES: usize = 10;
    let (&ticks, rest) = data.get(PLACE_BYTES..)?.split_first_chunk()?;
    let (&units, rest) = rest.get(MIDDLE_BYTES..)?.split_first_chunk()?;
    let bytes = usize::try_from(u32::from_le_bytes(units)).ok()?.checked_mul(2)?;
    let (title, rest) = rest.split_at_checked(bytes)?;
    let time = Duration::from_nanos(u64::from_le_bytes(ticks).saturating_mul(NANOSECONDS_PER_TICK));
    let chapter = Chapter {
        start: time.saturating_sub(preroll),
        end: None,
        title: text_of(title.get(..MAX_TEXT).unwrap_or(title)),
    };
    Some((chapter, rest))
}

/// Splits a text that ends with a zero from what follows it.
fn split_text(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let zero = data
        .as_chunks::<2>()
        .0
        .iter()
        .take(MAX_TEXT)
        .position(|unit| *unit == [0; 2])?;
    let (text, rest) = data.split_at_checked(2 * zero)?;
    Some((text, rest.get(2..)?))
}

impl Attribute {
    fn new(home: Home, name: &str, kind: u16, value: Vec<u8>) -> Self {
        Self {
            home,
            language: 0,
            stream: 0,
            name: name.to_owned(),
            name_bytes: to_bytes(name).into(),
            kind,
            value: value.into(),
        }
    }

    const fn is_tag(&self) -> bool {
        self.stream == 0
    }

    fn is_picture(&self) -> bool {
        self.is_tag() && self.name.eq_ignore_ascii_case(PICTURE)
    }

    /// `None` when it is no text and no number.
    fn text(&self) -> Option<String> {
        let bytes = self.value.bytes();
        let number = || bytes.first_chunk().map(|bytes| u16::from_le_bytes(*bytes));
        match self.kind {
            kind::TEXT => (bytes.len() <= MAX_TEXT).then(|| text_of(bytes)),
            kind::BOOL => number().map(|number| u16::from(number != 0).to_string()),
            kind::U16 => number().map(|number| number.to_string()),
            kind::U32 => bytes.first_chunk().map(|bytes| u32::from_le_bytes(*bytes).to_string()),
            kind::U64 => bytes.first_chunk().map(|bytes| u64::from_le_bytes(*bytes).to_string()),
            _ => None,
        }
    }

    fn picture(&self, cancel: &Cancel) -> Option<Result<Picture>> {
        let (&kind, rest) = self.value.bytes().split_first()?;
        let (len, rest) = rest.split_first_chunk()?;
        let (mime, rest) = split_text(rest)?;
        let (description, data) = split_text(rest)?;
        let data = data.get(..u32::from_le_bytes(*len) as usize).unwrap_or(data);
        Some(cancel.copy_of(data).map(|data| Picture {
            kind,
            mime: from_utf16(mime, Endian::Little),
            description: from_utf16(description, Endian::Little),
            data,
        }))
    }
}

impl AsfTag {
    pub(super) fn add_descriptions(&mut self, body: &Shared, offset: u64) -> Result<()> {
        let mut reader = ByteReader::new(body.bytes(), offset, Endian::Little, "the description of the content");
        let mut lengths = [0; DESCRIPTIONS.len()];
        for len in &mut lengths {
            *len = reader.u16()?;
        }
        for (description, len) in self.descriptions.iter_mut().zip(lengths) {
            let value = reader.bytes(len.into())?;
            if !value.is_empty() {
                *description = body.part(value);
            }
        }
        Ok(())
    }

    pub(super) fn add_attributes(&mut self, home: Home, body: &Shared, offset: u64, cancel: &Cancel) -> Result<()> {
        let mut reader = ByteReader::new(body.bytes(), offset, Endian::Little, "a list of attributes");
        for _ in 0..reader.u16()? {
            cancel.check()?;
            if self.attributes.len() >= MAX_ITEMS {
                return Err(Error::limit("the number of attributes", MAX_ITEMS).at_offset(offset));
            }
            let (language, stream, name, kind, value) = if home == Home::Extended {
                let len = reader.u16()?;
                let name = reader.bytes(len.into())?;
                let (kind, len) = (reader.u16()?, reader.u16()?);
                (0, 0, name, kind, reader.bytes(len.into())?)
            } else {
                let (language, stream) = (reader.u16()?, reader.u16()?);
                let (name_len, kind, len) = (reader.u16()?, reader.u16()?, reader.u32()?);
                let name = reader.bytes(name_len.into())?;
                (language, stream, name, kind, reader.bytes(len as usize)?)
            };
            self.attributes.push(Attribute {
                home,
                language,
                stream,
                name: text_of(name),
                name_bytes: body.part(name),
                kind,
                value: body.part(value),
            });
        }
        Ok(())
    }

    /// Nothing when all of them are empty.
    pub(super) fn render_descriptions(&self) -> Option<Parts> {
        let lengths = self.descriptions.iter().map(|value| value.bytes().len() as u16);
        if lengths.clone().all(|len| len == 0) {
            return None;
        }
        let mut body = Parts::from(lengths.flat_map(u16::to_le_bytes).collect::<Vec<_>>());
        for value in &self.descriptions {
            body.push_shared(value);
        }
        Some(body)
    }

    /// Nothing when a list has no attributes.
    pub(super) fn render_attributes(&self, home: Home) -> Result<Option<Parts>> {
        let of_list = || self.attributes.iter().filter(|attribute| attribute.home == home);
        let count = u16::try_from(of_list().count())
            .map_err(|_| Error::limit("the number of attributes in a list", u16::MAX))?;
        if count == 0 {
            return Ok(None);
        }
        let mut body = Parts::from(count.to_le_bytes().to_vec());
        for attribute in of_list() {
            let (name, value) = (attribute.name_bytes.bytes(), attribute.value.bytes());
            let name_len = (name.len() as u16).to_le_bytes();
            if home == Home::Extended {
                body.push(&name_len);
                body.push(name);
                body.push(&attribute.kind.to_le_bytes());
                body.push(&(value.len() as u16).to_le_bytes());
            } else {
                body.push(&attribute.language.to_le_bytes());
                body.push(&attribute.stream.to_le_bytes());
                body.push(&name_len);
                body.push(&attribute.kind.to_le_bytes());
                body.push(&(value.len() as u32).to_le_bytes());
                body.push(name);
            }
            body.push_shared(&attribute.value);
        }
        Ok(Some(body))
    }

    /// The object with marks, when they were changed. It is empty when none are left.
    pub(super) fn render_chapters(&self, first_packet: u64, cancel: &Cancel) -> Result<Option<Vec<u8>>> {
        let Some(chapters) = &self.new_chapters else {
            return Ok(None);
        };
        if chapters.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let mut body = MARKERS_NAME.to_vec();
        body.extend((chapters.len() as u32).to_le_bytes());
        body.extend([0; 4]);
        for chapter in chapters {
            cancel.check()?;
            body.extend(marker(chapter, self.preroll, first_packet));
        }
        Ok(Some(body))
    }

    /// Only the first value of a field stands where all programs look for it, because they expect a single one there.
    fn push(&mut self, name: &str, kind: u16, value: Vec<u8>, is_first: bool) {
        let slot = DESCRIPTIONS.iter().position(|description| *description == name);
        let slot = slot.and_then(|slot| self.descriptions.get_mut(slot));
        match slot {
            Some(slot) if is_first && is_short(&value) => *slot = value.into(),
            _ => {
                let is_extended = is_first && slot.is_none() && is_short(&value);
                let home = if is_extended { Home::Extended } else { Home::Library };
                self.attributes.push(Attribute::new(home, name, kind, value));
            }
        }
    }

    /// The disc and the number of discs are one attribute, unlike the tracks.
    fn add_disc_total(&mut self, total: &str) {
        let old = self.attributes.iter().position(|attribute| attribute.name == DISC);
        let number = old.and_then(|index| self.attributes.remove(index).text());
        let value = format!("{}/{total}", number.as_deref().unwrap_or("0"));
        self.push(DISC, kind::TEXT, to_bytes(&value), true);
    }
}

impl TagStore for AsfTag {
    fn format(&self) -> TagFormat {
        TagFormat::Asf
    }

    fn fields(&self, cancel: &Cancel) -> Result<Vec<Field>> {
        let mut fields = Vec::new();
        for (name, value) in DESCRIPTIONS.iter().zip(&self.descriptions) {
            let text = text_of(value.bytes());
            if !text.is_empty() {
                push_field(&mut fields, key_of(name), name, text);
            }
        }
        let described = fields.clone();
        for attribute in self.attributes.iter().filter(|attribute| attribute.is_tag()) {
            cancel.check()?;
            let key = key_of(&attribute.name);
            // Some programs, ffmpeg among them, write a description once more as an attribute.
            if let Some(text) = attribute.text()
                && !described.iter().any(|field| field.key == key && field.value == text)
            {
                push_field(&mut fields, key, &attribute.name, text);
            }
        }
        Ok(fields)
    }

    fn pictures(&self, cancel: &Cancel) -> Result<Vec<Picture>> {
        let pictures = self.attributes.iter().filter(|attribute| attribute.is_picture());
        pictures.filter_map(|attribute| attribute.picture(cancel)).collect()
    }

    fn chapters(&self, cancel: &Cancel) -> Result<Vec<Chapter>> {
        /// A fixed name, the number of marks and a fixed number.
        const START_BYTES: usize = 22;
        let mut chapters = Vec::new();
        let start = self.markers.bytes().split_at_checked(START_BYTES);
        let Some((&name_bytes, rest)) = start.and_then(|(_, rest)| rest.split_first_chunk()) else {
            return Ok(chapters);
        };
        let mut rest = rest
            .get(usize::from(u16::from_le_bytes(name_bytes))..)
            .unwrap_or_default();
        while let Some((chapter, behind)) = split_marker(rest, self.preroll) {
            cancel.check()?;
            if chapters.len() == MAX_ITEMS {
                break;
            }
            chapters.push(chapter);
            rest = behind;
        }
        chapters.sort_by_key(|chapter| chapter.start);
        Ok(chapters)
    }

    fn remove(&mut self, key: &TagKey, cancel: &Cancel) -> Result<()> {
        for (name, value) in DESCRIPTIONS.iter().zip(&mut self.descriptions) {
            if key_of(name).is_same(key) {
                *value = Shared::default();
            }
        }
        retain(&mut self.attributes, cancel, |attribute| {
            Ok(!attribute.is_tag() || !key_of(&attribute.name).is_same(key))
        })
    }

    fn add(&mut self, key: &TagKey, values: &[String]) {
        if *key == TagKey::DiscTotal {
            if let Some(total) = values.first() {
                self.add_disc_total(total);
            }
            return;
        }
        let own_name = match key.free() {
            Some(free) => Some(free.asf.unwrap_or(free.name)),
            None => key.names().and_then(|names| names.asf),
        };
        let name = own_name.map_or_else(|| key.to_string(), ToOwned::to_owned);
        if name.is_empty() || !is_short(&to_bytes(&name)) {
            return;
        }
        for (index, value) in values.iter().enumerate() {
            let (kind, value) = match value.as_str() {
                "0" | "1" if *key == TagKey::Compilation => {
                    (kind::BOOL, u32::from(value == "1").to_le_bytes().to_vec())
                }
                _ => (kind::TEXT, to_bytes(value)),
            };
            self.push(&name, kind, value, index == 0);
        }
    }

    fn set_pictures(&mut self, pictures: &[Picture], cancel: &Cancel) -> Result<()> {
        self.attributes.retain(|attribute| !attribute.is_picture());
        for (index, picture) in pictures.iter().enumerate() {
            let mut value = vec![picture.kind];
            value.extend((picture.data.len() as u32).to_le_bytes());
            value.extend(to_bytes(&picture.mime));
            value.extend(to_bytes(&picture.description));
            value.reserve_exact(picture.data.len());
            cancel.copy(&picture.data, &mut value)?;
            self.push(PICTURE, kind::BYTES, value, index == 0);
        }
        Ok(())
    }

    fn set_chapters(&mut self, chapters: &[Chapter], _cancel: &Cancel) -> Result<()> {
        if chapters.len() > MAX_ITEMS {
            return Err(Error::limit("the number of chapters in ASF", MAX_ITEMS));
        }
        self.new_chapters = Some(chapters.to_vec());
        Ok(())
    }

    fn clear(&mut self) {
        self.descriptions = Default::default();
        self.attributes.retain(|attribute| !attribute.is_tag());
    }

    fn joins_totals(&self, _number: &TagKey) -> bool {
        false
    }
}
