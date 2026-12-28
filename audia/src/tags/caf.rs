//! The chunk `info` of the Core Audio Format: names and texts, each closed by a zero.

use super::{
    Field, Picture, TagFormat, TagKey,
    data::{MAX_ITEMS, MAX_TEXT, Parts, Shared, retain},
    store::{TagStore, push_field},
    text::from_utf8_or_latin1,
};
use crate::{
    control::Cancel,
    error::{Error, Result},
};

const COUNT_BYTES: usize = 4;
/// Entries whose names begin with it are not meant for the user.
const PRIVATE: u8 = b'.';

/// Names of Apple that differ from those of all other formats.
static NAMES: [(TagKey, &str); 11] = [
    (TagKey::Title, "title"),
    (TagKey::Artist, "artist"),
    (TagKey::Album, "album"),
    (TagKey::Composer, "composer"),
    (TagKey::Genre, "genre"),
    (TagKey::Date, "year"),
    (TagKey::TrackNumber, "track number"),
    (TagKey::Comment, "comments"),
    (TagKey::Copyright, "copyright"),
    (TagKey::Bpm, "tempo"),
    (TagKey::Encoder, "encoding application"),
];

#[derive(Debug, Clone)]
struct Item {
    name: Shared,
    value: Shared,
}

#[derive(Debug, Clone, Default)]
pub(super) struct CafInfo {
    items: Vec<Item>,
}

impl CafInfo {
    /// Room behind the last entry is left out.
    pub(super) fn parse(whole: &Shared, offset: u64, cancel: &Cancel) -> Result<Self> {
        let (count, mut rest) = whole
            .bytes()
            .split_first_chunk::<COUNT_BYTES>()
            .ok_or_else(|| Error::damaged("the tags have no beginning", offset))?;
        let count = u32::from_be_bytes(*count) as usize;
        if count > MAX_ITEMS {
            return Err(Error::limit("the number of tags", MAX_ITEMS).at_offset(offset));
        }
        let mut items = Vec::new();
        for _ in 0..count {
            cancel.check()?;
            let mut text = || {
                let (text, behind) = rest.split_at_checked(memchr::memchr(0, rest)?)?;
                rest = behind.get(1..)?;
                Some(whole.part(text))
            };
            let (Some(name), Some(value)) = (text(), text()) else {
                return Err(Error::damaged("a tag is not finished", offset));
            };
            items.push(Item { name, value });
        }
        Ok(Self { items })
    }

    /// Nothing when there are no entries.
    pub(super) fn render(&self) -> Parts {
        let mut data = Parts::default();
        if self.items.is_empty() {
            return data;
        }
        data.push(&(self.items.len() as u32).to_be_bytes());
        for Item { name, value } in &self.items {
            for text in [name, value] {
                data.push_shared(text);
                data.push(&[0]);
            }
        }
        data
    }
}

fn key_of(name: &str) -> TagKey {
    let known = NAMES.iter().find(|(_, own)| own.eq_ignore_ascii_case(name));
    known.map_or_else(|| TagKey::of_name(name), |(key, _)| key.clone())
}

fn name_of(name: &Shared) -> String {
    let bytes = name.bytes();
    from_utf8_or_latin1(bytes.get(..MAX_TEXT).unwrap_or(bytes))
}

impl TagStore for CafInfo {
    fn format(&self) -> TagFormat {
        TagFormat::Caf
    }

    fn fields(&self, cancel: &Cancel) -> Result<Vec<Field>> {
        let mut fields = Vec::new();
        for Item { name, value } in &self.items {
            cancel.check()?;
            if name.bytes().first() != Some(&PRIVATE) && value.bytes().len() <= MAX_TEXT {
                let name = name_of(name);
                push_field(&mut fields, key_of(&name), &name, from_utf8_or_latin1(value.bytes()));
            }
        }
        Ok(fields)
    }

    fn pictures(&self, _cancel: &Cancel) -> Result<Vec<Picture>> {
        Ok(Vec::new())
    }

    fn remove(&mut self, key: &TagKey, cancel: &Cancel) -> Result<()> {
        retain(&mut self.items, cancel, |item| {
            Ok(!key_of(&name_of(&item.name)).is_same(key))
        })
    }

    /// A name may be there only once, and commas stand between its values.
    fn add(&mut self, key: &TagKey, values: &[String]) {
        let own = NAMES.iter().find(|(known, _)| known == key);
        let name = own.map_or_else(|| key.to_string(), |(_, name)| (*name).to_owned());
        let text = |text: String| Shared::from(text.replace('\0', "").into_bytes());
        if !name.is_empty() {
            self.items.push(Item {
                name: text(name),
                value: text(values.join(",")),
            });
        }
    }

    fn set_pictures(&mut self, _pictures: &[Picture], _cancel: &Cancel) -> Result<()> {
        Ok(())
    }

    fn clear(&mut self) {
        self.items.clear();
    }
}
