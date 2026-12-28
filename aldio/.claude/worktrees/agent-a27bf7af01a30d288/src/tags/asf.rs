//! Tags of ASF: five short descriptions, and attributes with a name and a type, in one of three lists.

use super::{
    Field, Picture, TagFormat, TagKey,
    data::{MAX_ITEMS, MAX_TEXT, Parts, Shared, retain},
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
        .unwrap_or_else(|| TagKey::of_name(name))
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
        let own_name = key.names().and_then(|names| names.asf);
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

    fn clear(&mut self) {
        self.descriptions = Default::default();
        self.attributes.retain(|attribute| !attribute.is_tag());
    }

    fn joins_totals(&self) -> bool {
        false
    }
}
