//! The notes `onMetaData` of FLV: names with values of the Action Message Format (AMF 0), of which the texts are fields.

use super::{
    Field, Picture, TagFormat, TagKey,
    data::{MAX_ITEMS, MAX_TEXT, Parts, Shared, retain},
    store::{TagStore, push_field},
    text::from_utf8_or_latin1,
};
use crate::{control::Cancel, error::Result};

/// The first text of the notes about the whole file.
const NAME: &[u8] = b"\x02\0\x0aonMetaData";
/// An empty name and the kind `END`.
const END: &[u8] = &[0, 0, kind::END];
const NUMBER_BYTES: usize = 8;
const MAX_DEPTH: usize = 8;
const VALUES_SEPARATOR: &str = "/";

mod kind {
    pub(super) const NUMBER: u8 = 0;
    pub(super) const BOOLEAN: u8 = 1;
    pub(super) const TEXT: u8 = 2;
    pub(super) const OBJECT: u8 = 3;
    pub(super) const NULL: u8 = 5;
    pub(super) const UNDEFINED: u8 = 6;
    pub(super) const REFERENCE: u8 = 7;
    /// An object that tells the number of its entries.
    pub(super) const MAP: u8 = 8;
    pub(super) const END: u8 = 9;
    pub(super) const LIST: u8 = 10;
    pub(super) const DATE: u8 = 11;
    pub(super) const LONG_TEXT: u8 = 12;
}

/// Names of ffmpeg and of other programs that differ from those of all other formats.
static NAMES: [(TagKey, &str); 14] = [
    (TagKey::Title, "title"),
    (TagKey::Artist, "artist"),
    (TagKey::Album, "album"),
    (TagKey::AlbumArtist, "album_artist"),
    (TagKey::Composer, "composer"),
    (TagKey::Genre, "genre"),
    (TagKey::Date, "date"),
    (TagKey::TrackNumber, "track"),
    (TagKey::DiscNumber, "disc"),
    (TagKey::Comment, "comment"),
    (TagKey::Copyright, "copyright"),
    (TagKey::Encoder, "encoder"),
    (TagKey::Artist, "author"),
    (TagKey::Artist, "creator"),
];

/// Numbers with these names tell places in the file, or its size.
const PLACES: [&[u8]; 3] = [b"filepositions", b"filesize", b"lastkeyframelocation"];

/// Room that GStreamer keeps for the places of the key pictures. ffmpeg reads none of the notes when it is long.
const FILLER: &[u8] = b"gstfiller";

#[derive(Debug, Clone)]
struct Item {
    name: Shared,
    /// With the byte of its kind.
    value: Shared,
    /// Numbers in the value that tell places in the file.
    places: Vec<usize>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct FlvNotes {
    items: Vec<Item>,
    /// What follows the entries.
    rest: Shared,
}

/// Goes over values.
struct Reader<'a> {
    data: &'a [u8],
    at: usize,
    places: Vec<usize>,
    cancel: &'a Cancel,
}

impl<'a> Reader<'a> {
    fn bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        let bytes = self.data.get(self.at..)?.get(..len)?;
        self.at += len;
        Some(bytes)
    }

    fn short(&mut self) -> Option<usize> {
        self.bytes(2)?
            .first_chunk()
            .map(|&bytes| usize::from(u16::from_be_bytes(bytes)))
    }

    fn long(&mut self) -> Option<usize> {
        self.bytes(4)?
            .first_chunk()
            .map(|&bytes| u32::from_be_bytes(bytes) as usize)
    }

    /// The name of the next entry, `None` behind the last one.
    fn name(&mut self) -> Option<Option<&'a [u8]>> {
        if self.at == self.data.len() {
            // Some programs forget the end.
            return Some(None);
        }
        if self.data.get(self.at..)?.starts_with(END) {
            self.at += END.len();
            return Some(None);
        }
        let len = self.short()?;
        self.bytes(len).map(Some)
    }

    /// Passes one value. `None` when it is not understood or the way was stopped.
    fn pass(&mut self, name: &[u8], depth: usize) -> Option<()> {
        if depth > MAX_DEPTH || self.cancel.check().is_err() {
            return None;
        }
        match *self.bytes(1)?.first()? {
            kind::NUMBER => {
                if PLACES.contains(&name) {
                    self.places.push(self.at);
                }
                self.bytes(NUMBER_BYTES)?;
            }
            kind::BOOLEAN => _ = self.bytes(1)?,
            kind::TEXT => {
                let len = self.short()?;
                self.bytes(len)?;
            }
            kind::LONG_TEXT => {
                let len = self.long()?;
                self.bytes(len)?;
            }
            kind::NULL | kind::UNDEFINED => {}
            kind::REFERENCE => _ = self.bytes(2)?,
            // Milliseconds and a time zone.
            kind::DATE => _ = self.bytes(NUMBER_BYTES + 2)?,
            kind @ (kind::OBJECT | kind::MAP) => {
                if kind == kind::MAP {
                    self.long()?;
                }
                while let Some(name) = self.name()? {
                    self.pass(name, depth + 1)?;
                }
            }
            kind::LIST => {
                for _ in 0..self.long()? {
                    self.pass(name, depth + 1)?;
                }
            }
            _ => return None,
        }
        Some(())
    }
}

impl FlvNotes {
    pub(super) fn is_start(body: &[u8]) -> bool {
        body.starts_with(NAME)
    }

    pub(super) const START_BYTES: usize = NAME.len();

    pub(super) const fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// `None` when they are not understood.
    pub(super) fn parse(whole: &Shared, cancel: &Cancel) -> Result<Option<Self>> {
        let mut reader = Reader {
            data: whole.bytes(),
            at: 0,
            places: Vec::new(),
            cancel,
        };
        let notes = Self::read(whole, &mut reader);
        cancel.check()?;
        Ok(notes)
    }

    fn read(whole: &Shared, reader: &mut Reader<'_>) -> Option<Self> {
        reader.bytes(NAME.len())?;
        match *reader.bytes(1)?.first()? {
            kind::MAP => _ = reader.long()?,
            kind::OBJECT => {}
            _ => return None,
        }
        let mut items = Vec::new();
        while let Some(name) = reader.name()? {
            if items.len() == MAX_ITEMS {
                return None;
            }
            let start = reader.at;
            reader.pass(name, 0)?;
            let places = core::mem::take(&mut reader.places);
            if name == FILLER {
                continue;
            }
            items.push(Item {
                name: whole.part(name),
                value: whole.part(reader.data.get(start..reader.at)?),
                places: places.into_iter().map(|place| place - start).collect(),
            });
        }
        Some(Self {
            items,
            rest: whole.part(reader.data.get(reader.at..)?),
        })
    }

    pub(super) fn render(&self) -> Parts {
        let mut data = Parts::default();
        data.push(NAME);
        data.push(&[kind::MAP]);
        data.push(&(self.items.len() as u32).to_be_bytes());
        for Item { name, value, .. } in &self.items {
            data.push(&(name.bytes().len() as u16).to_be_bytes());
            data.push_shared(name);
            data.push_shared(value);
        }
        data.push(END);
        data.push_shared(&self.rest);
        data
    }

    /// Everything from `start` on in the file moves by so many bytes.
    pub(super) fn move_places(&mut self, start: u64, by: i64) {
        if by == 0 {
            return;
        }
        for item in self.items.iter_mut().filter(|item| !item.places.is_empty()) {
            let mut value = item.value.bytes().to_vec();
            for &place in &item.places {
                let number = value.get_mut(place..).and_then(<[u8]>::first_chunk_mut::<NUMBER_BYTES>);
                if let Some(number) = number {
                    let old = f64::from_be_bytes(*number);
                    if old >= start as f64 {
                        *number = (old + by as f64).to_be_bytes();
                    }
                }
            }
            item.value = value.into();
        }
    }
}

fn text_of(value: &[u8]) -> Option<&[u8]> {
    match value {
        [kind::TEXT, _, _, text @ ..] | [kind::LONG_TEXT, _, _, _, _, text @ ..] => Some(text),
        _ => None,
    }
}

fn key_of(name: &str) -> TagKey {
    let known = NAMES.iter().find(|(_, own)| own.eq_ignore_ascii_case(name));
    known.map_or_else(|| TagKey::of_name(name), |(key, _)| key.clone())
}

impl TagStore for FlvNotes {
    fn format(&self) -> TagFormat {
        TagFormat::Flv
    }

    fn fields(&self, cancel: &Cancel) -> Result<Vec<Field>> {
        let mut fields = Vec::new();
        for item in &self.items {
            cancel.check()?;
            if let Some(text) = text_of(item.value.bytes()).filter(|text| text.len() <= MAX_TEXT) {
                let name = from_utf8_or_latin1(item.name.bytes());
                let text = from_utf8_or_latin1(text);
                push_field(
                    &mut fields,
                    key_of(&name),
                    &name,
                    text.trim_end_matches('\0').to_owned(),
                );
            }
        }
        Ok(fields)
    }

    fn pictures(&self, _cancel: &Cancel) -> Result<Vec<Picture>> {
        Ok(Vec::new())
    }

    fn remove(&mut self, key: &TagKey, cancel: &Cancel) -> Result<()> {
        retain(&mut self.items, cancel, |item| {
            let is_text = text_of(item.value.bytes()).is_some();
            Ok(!is_text || !key_of(&from_utf8_or_latin1(item.name.bytes())).is_same(key))
        })
    }

    /// A name may be there only once.
    fn add(&mut self, key: &TagKey, values: &[String]) {
        let own = NAMES.iter().find(|(known, _)| known == key);
        let name = own.map_or_else(|| key.to_string(), |(_, name)| (*name).to_owned());
        let text = values.join(VALUES_SEPARATOR);
        let (Ok(_), Ok(len)) = (u16::try_from(name.len()), u32::try_from(text.len())) else {
            return;
        };
        if name.is_empty() {
            return;
        }
        let head = match u16::try_from(len) {
            Ok(len) => [&[kind::TEXT][..], &len.to_be_bytes()].concat(),
            Err(_) => [&[kind::LONG_TEXT][..], &len.to_be_bytes()].concat(),
        };
        self.items.push(Item {
            name: name.into_bytes().into(),
            value: [head, text.into_bytes()].concat().into(),
            places: Vec::new(),
        });
    }

    fn set_pictures(&mut self, _pictures: &[Picture], _cancel: &Cancel) -> Result<()> {
        Ok(())
    }

    /// Numbers and lists describe the file itself.
    fn clear(&mut self) {
        self.items.retain(|item| text_of(item.value.bytes()).is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, value: &[u8]) -> Vec<u8> {
        [&(name.len() as u16).to_be_bytes(), name.as_bytes(), value].concat()
    }

    fn number(value: f64) -> Vec<u8> {
        [&[kind::NUMBER][..], &value.to_be_bytes()].concat()
    }

    fn list(values: &[f64]) -> Vec<u8> {
        let head = [&[kind::LIST][..], &(values.len() as u32).to_be_bytes()].concat();
        values.iter().fold(head, |list, &value| [list, number(value)].concat())
    }

    fn whole(places: &[f64], size: f64, title: &str) -> Vec<u8> {
        let text = [&[kind::TEXT, 0, title.len() as u8], title.as_bytes()].concat();
        let jumps = [
            entry("filepositions", &list(places)),
            entry("times", &list(&[0.0, 900.0])),
        ]
        .concat();
        [
            NAME,
            &[kind::MAP, 0, 0, 0, 4],
            &entry("duration", &number(500.0)),
            &entry("keyframes", &[&[kind::OBJECT][..], &jumps, END].concat()),
            &entry("filesize", &number(size)),
            &entry("title", &text),
            END,
            b"rest",
        ]
        .concat()
    }

    #[test]
    fn places_in_the_file_move_with_the_notes() {
        let cancel = Cancel::default();
        let old = whole(&[20.0, 700.0], 1000.0, "abc");
        let mut notes = FlvNotes::parse(&old.clone().into(), &cancel).unwrap().unwrap();
        assert_eq!(notes.render().joined(&cancel).unwrap().bytes(), old);
        notes.remove(&TagKey::Title, &cancel).unwrap();
        notes.add(&TagKey::Title, &["a longer one".to_owned()]);
        notes.move_places(300, 9);
        let new = whole(&[20.0, 709.0], 1009.0, "a longer one");
        assert_eq!(notes.render().joined(&cancel).unwrap().bytes(), new);
    }

    #[test]
    fn what_is_cut_off_or_too_deep_is_not_understood() {
        let cancel = Cancel::default();
        let good = whole(&[20.0], 1000.0, "abc");
        for len in 0..good.len() - END.len() - b"rest".len() {
            let part = good[..len].to_vec().into();
            // Without the last entries it looks like notes of programs that forget the end.
            if let Some(notes) = FlvNotes::parse(&part, &cancel).unwrap() {
                assert!(notes.items.len() < 4, "{len}");
            }
        }
        let deep = entry("a", &[kind::OBJECT]).repeat(1000);
        let deep = [NAME, &[kind::MAP, 0, 0, 0, 1], &deep].concat();
        assert!(FlvNotes::parse(&deep.into(), &cancel).unwrap().is_none());
    }

    #[test]
    fn room_of_gstreamer_is_no_tag() {
        let text = |text: &[u8]| [&[kind::TEXT, 0, text.len() as u8], text].concat();
        let entries = [entry("gstfiller", &text(b"    ")), entry("creator", &text(b"one"))].concat();
        let notes = [NAME, &[kind::MAP, 0, 0, 0, 2], &entries, END].concat();
        let notes = FlvNotes::parse(&notes.into(), &Cancel::default()).unwrap().unwrap();
        let fields = notes.fields(&Cancel::default()).unwrap();
        assert_eq!(fields.len(), 1);
        assert_eq!((&fields[0].key, fields[0].value.as_str()), (&TagKey::Artist, "one"));
        let new = notes.render().joined(&Cancel::default()).unwrap();
        assert!(!new.bytes().windows(FILLER.len()).any(|name| name == FILLER));
    }
}
