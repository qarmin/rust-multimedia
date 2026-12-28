//! The list `ilst` of MP4, as iTunes writes it.

use super::{
    Chapter, Field, Picture, TagFormat, TagKey, chapters,
    data::{MAX_ITEMS, MAX_TEXT, Parts, Shared, retain},
    free_names::FreeName,
    genres::genre_name,
    store::{TagStore, push_field, split_pair},
    text::{from_latin1, from_utf8_or_latin1, from_utf16},
};
use crate::{control::Cancel, error::Result, media::Endian};

const CUSTOM: [u8; 4] = *b"----";
const COVER: [u8; 4] = *b"covr";
const TRACK: [u8; 4] = *b"trkn";
const DISC: [u8; 4] = *b"disk";
const TEMPO: [u8; 4] = *b"tmpo";
const MOVEMENT: [u8; 4] = *b"\xa9mvi";
const MOVEMENTS: [u8; 4] = *b"\xa9mvc";
const COMPILATION: [u8; 4] = *b"cpil";
/// Number of ID3v1 plus one.
const GENRE_NUMBER: [u8; 4] = *b"gnre";
const DATA: [u8; 4] = *b"data";
const NAME: [u8; 4] = *b"name";
const MEAN: [u8; 4] = *b"mean";
const CUSTOM_MEAN: &[u8] = b"com.apple.iTunes";
/// Version, flags and language in front of a value; `name` and `mean` have no language.
const VALUE_HEADER_BYTES: usize = 8;
const NAME_HEADER_BYTES: usize = 4;

const NUMBERS: u32 = 0;
const UTF8: u32 = 1;
const UTF16: u32 = 2;
const JPEG: u32 = 13;
const PNG: u32 = 14;
const INTEGER: u32 = 21;
const BMP: u32 = 27;

/// A box in memory.
#[derive(Clone)]
pub(super) struct Atom {
    pub(super) kind: [u8; 4],
    pub(super) body: Parts,
}

/// Boxes that follow each other, `None` when one of them is broken or there are too many.
pub(super) fn parse_atoms(whole: &Shared) -> Option<Vec<Atom>> {
    const HEADER_BYTES: usize = 8;
    const LONG_HEADER_BYTES: usize = 16;
    let mut atoms = Vec::new();
    let mut data = whole.bytes();
    // Rests that are too short for a header are padding, as is the zero at the end of `udta`.
    while let Some((size, rest)) = data.split_first_chunk::<4>().filter(|_| data.len() >= HEADER_BYTES) {
        let &kind = rest.first_chunk()?;
        let (header, size) = match u32::from_be_bytes(*size) {
            0 => (HEADER_BYTES, data.len()),
            1 => {
                let long = data.get(HEADER_BYTES..)?.first_chunk()?;
                (LONG_HEADER_BYTES, usize::try_from(u64::from_be_bytes(*long)).ok()?)
            }
            size => (HEADER_BYTES, size as usize),
        };
        if atoms.len() == MAX_ITEMS {
            return None;
        }
        atoms.push(Atom {
            kind,
            body: whole.part(data.get(header..size)?).into(),
        });
        data = data.get(size..)?;
    }
    Some(atoms)
}

pub(super) fn push_atom(out: &mut Parts, kind: [u8; 4], body: &Parts) {
    let size = body.len() + 8;
    if let Ok(size) = u32::try_from(size) {
        out.push(&size.to_be_bytes());
        out.push(&kind);
    } else {
        out.push(&1_u32.to_be_bytes());
        out.push(&kind);
        out.push(&(size as u64 + 8).to_be_bytes());
    }
    out.append(body);
}

#[derive(Clone, Default)]
pub(super) struct ItemList {
    items: Vec<Atom>,
    /// Body of the box with chapters, which lies beside the list.
    pub(super) chapters: Option<Shared>,
    /// Those of a track of text, looked for only without that box.
    pub(super) text_chapters: Vec<Chapter>,
    /// The track of text must not tell the old ones any more.
    pub(super) are_chapters_new: bool,
}

struct Value<'a> {
    kind: u32,
    data: &'a [u8],
}

impl Value<'_> {
    fn text(&self) -> Option<String> {
        match self.kind {
            _ if self.data.len() > MAX_TEXT => None,
            UTF8 => Some(from_utf8_or_latin1(self.data)),
            UTF16 => Some(from_utf16(self.data, Endian::Big)),
            INTEGER | NUMBERS if (1..=8).contains(&self.data.len()) => {
                let number = self
                    .data
                    .iter()
                    .fold(0_u64, |number, &byte| number << 8 | u64::from(byte));
                Some(number.to_string())
            }
            _ => None,
        }
    }

    fn pair(&self) -> Option<String> {
        let &[_, _, n1, n0, t1, t0, ..] = self.data else {
            return None;
        };
        Some(format!(
            "{}/{}",
            u16::from_be_bytes([n1, n0]),
            u16::from_be_bytes([t1, t0])
        ))
    }
}

impl ItemList {
    pub(super) fn parse(data: &Shared) -> Option<Self> {
        Some(Self {
            items: parse_atoms(data)?,
            chapters: None,
            text_chapters: Vec::new(),
            are_chapters_new: false,
        })
    }

    /// Takes items of another list, except for kinds that this one has.
    pub(super) fn add_missing(&mut self, other: Self) {
        let own: Vec<_> = self.items.iter().map(|item| item.kind).collect();
        let missing = other.items.into_iter().filter(|item| !own.contains(&item.kind));
        self.items.extend(missing);
    }

    pub(super) fn push_texts(&mut self, kind: [u8; 4], texts: Vec<String>) {
        let values: Vec<_> = texts.into_iter().map(|text| (UTF8, text.into_bytes().into())).collect();
        self.push(kind, &values);
    }

    pub(super) fn render(&self) -> Parts {
        let mut data = Parts::default();
        for item in &self.items {
            push_atom(&mut data, item.kind, &item.body);
        }
        data
    }

    pub(super) const fn is_empty(&self) -> bool {
        self.items.is_empty() && self.chapters.is_none()
    }

    fn push(&mut self, kind: [u8; 4], values: &[(u32, Shared)]) {
        let mut body = Parts::default();
        push_values(&mut body, values);
        self.items.push(Atom { kind, body });
    }
}

fn push_values(body: &mut Parts, values: &[(u32, Shared)]) {
    for (kind, data) in values {
        let mut value = Parts::default();
        value.push(&kind.to_be_bytes());
        value.push(&[0; 4]);
        value.push_shared(data);
        push_atom(body, DATA, &value);
    }
}

/// The boxes inside of an item. All of its values may be pictures, so nothing is copied unless the item is new.
fn parts_of(item: &Atom, cancel: &Cancel) -> Result<Vec<([u8; 4], Shared)>> {
    let parts = parse_atoms(&item.body.joined(cancel)?).unwrap_or_default();
    let whole = |part: Atom| Ok((part.kind, part.body.joined(cancel)?));
    parts.into_iter().map(whole).collect()
}

fn values(parts: &[([u8; 4], Shared)]) -> impl Iterator<Item = Value<'_>> {
    parts.iter().filter(|(kind, _)| *kind == DATA).filter_map(|(_, body)| {
        let (kind, rest) = body.bytes().split_first_chunk()?;
        Some(Value {
            kind: u32::from_be_bytes(*kind),
            data: rest.get(VALUE_HEADER_BYTES - size_of::<u32>()..)?,
        })
    })
}

fn key_of(kind: [u8; 4], parts: &[([u8; 4], Shared)]) -> TagKey {
    match kind {
        CUSTOM => {
            let name = parts.iter().find(|(kind, _)| *kind == NAME);
            let name = name.and_then(|(_, name)| name.bytes().get(NAME_HEADER_BYTES..));
            let name = name.filter(|name| name.len() <= MAX_TEXT);
            TagKey::of_name(&from_utf8_or_latin1(name.unwrap_or_default()))
        }
        GENRE_NUMBER => TagKey::Genre,
        kind => {
            let key = TagKey::find(|names| names.mp4 == Some(kind));
            let free = || FreeName::find(|free| free.mp4 == Some(kind)).map(FreeName::key);
            key.or_else(free).unwrap_or_else(|| TagKey::Custom(from_latin1(&kind)))
        }
    }
}

impl TagStore for ItemList {
    fn format(&self) -> TagFormat {
        TagFormat::Mp4
    }

    fn fields(&self, cancel: &Cancel) -> Result<Vec<Field>> {
        let mut fields = Vec::new();
        for item in self.items.iter().filter(|item| item.kind != COVER) {
            cancel.check()?;
            let parts = parts_of(item, cancel)?;
            let key = key_of(item.kind, &parts);
            for value in values(&parts) {
                cancel.check()?;
                let text = match item.kind {
                    TRACK | DISC => value.pair(),
                    GENRE_NUMBER => {
                        let number = value.data.last().map(|&number| usize::from(number).wrapping_sub(1));
                        number.and_then(genre_name).map(str::to_owned)
                    }
                    _ => value.text(),
                };
                if let Some(text) = text {
                    push_field(&mut fields, key.clone(), &from_latin1(&item.kind), text);
                }
            }
        }
        Ok(fields)
    }

    fn pictures(&self, cancel: &Cancel) -> Result<Vec<Picture>> {
        let mut pictures = Vec::new();
        for item in self.items.iter().filter(|item| item.kind == COVER) {
            for value in values(&parts_of(item, cancel)?) {
                pictures.push(Picture::front(cancel.copy_of(value.data)?));
            }
        }
        Ok(pictures)
    }

    fn chapters(&self, cancel: &Cancel) -> Result<Vec<Chapter>> {
        match &self.chapters {
            Some(body) => chapters::of_nero(body.bytes(), cancel),
            None => Ok(self.text_chapters.clone()),
        }
    }

    fn remove(&mut self, key: &TagKey, cancel: &Cancel) -> Result<()> {
        retain(&mut self.items, cancel, |item| {
            Ok(item.kind == COVER || !key_of(item.kind, &parts_of(item, cancel)?).is_same(key))
        })
    }

    fn add(&mut self, key: &TagKey, values: &[String]) {
        let texts: Vec<_> = values
            .iter()
            .map(|value| (UTF8, value.clone().into_bytes().into()))
            .collect();
        let first = values.first().map_or("", String::as_str);
        let free = key.free();
        let own_kind = key.names().and_then(|names| names.mp4);
        match own_kind.or_else(|| free?.mp4) {
            Some(kind @ (TRACK | DISC)) => {
                let (number, total) = split_pair(first);
                let mut data = vec![0, 0];
                data.extend(number.to_be_bytes());
                data.extend(total.to_be_bytes());
                if kind == TRACK {
                    data.extend([0, 0]);
                }
                self.push(kind, &[(NUMBERS, data.into())]);
            }
            Some(TEMPO) => {
                if let Ok(tempo) = first.trim().parse::<f32>() {
                    self.push(
                        TEMPO,
                        &[(INTEGER, (tempo.round() as u16).to_be_bytes().to_vec().into())],
                    );
                }
            }
            Some(kind @ (MOVEMENT | MOVEMENTS)) => {
                if let Ok(number) = first.trim().parse::<u16>() {
                    self.push(kind, &[(INTEGER, number.to_be_bytes().to_vec().into())]);
                }
            }
            Some(COMPILATION) => self.push(COMPILATION, &[(INTEGER, vec![u8::from(first.trim() != "0")].into())]),
            Some(kind) => self.push(kind, &texts),
            None => {
                let mut body = Parts::default();
                let name = free.map_or_else(|| key.to_string(), |free| free.spelled().to_owned());
                for (kind, text) in [(MEAN, CUSTOM_MEAN), (NAME, name.as_bytes())] {
                    push_atom(&mut body, kind, &[&[0; NAME_HEADER_BYTES], text].concat().into());
                }
                push_values(&mut body, &texts);
                self.items.push(Atom { kind: CUSTOM, body });
            }
        }
    }

    fn set_pictures(&mut self, pictures: &[Picture], cancel: &Cancel) -> Result<()> {
        self.items.retain(|item| item.kind != COVER);
        let kind = |picture: &Picture| match picture.mime.as_str() {
            "image/png" => PNG,
            "image/bmp" => BMP,
            _ => JPEG,
        };
        let copy = |picture| Ok((kind(picture), cancel.copy_of(&picture.data)?.into()));
        let values = pictures.iter().map(copy).collect::<Result<Vec<_>>>()?;
        if !values.is_empty() {
            self.push(COVER, &values);
        }
        Ok(())
    }

    fn set_chapters(&mut self, chapters: &[Chapter], _cancel: &Cancel) -> Result<()> {
        self.chapters = if chapters.is_empty() {
            None
        } else {
            Some(chapters::to_nero(chapters)?.into())
        };
        self.text_chapters.clear();
        self.are_chapters_new = true;
        Ok(())
    }

    fn clear(&mut self) {
        self.items.clear();
    }

    /// The numbers of movements lie in two items.
    fn joins_totals(&self, number: &TagKey) -> bool {
        *number != TagKey::MovementNumber
    }
}
