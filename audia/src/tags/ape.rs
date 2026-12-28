//! APEv1 and APEv2.

use super::{
    Chapter, Field, Picture, TagFormat, TagKey, cue_sheet,
    data::{MAX_ITEMS, MAX_TEXT, Parts, Shared, retain},
    free_names::FreeName,
    store::{TagStore, push_field},
    text::{from_utf8_or_latin1, until_zero},
};
use crate::{
    bytes::ByteReader,
    control::Cancel,
    error::{Error, Result},
    media::Endian,
};

const MARKER: &[u8; 8] = b"APETAGEX";
const FOOTER_BYTES: usize = 32;
const VERSION: u32 = 2000;
const HAS_HEADER: u32 = 1 << 31;
const IS_HEADER: u32 = 1 << 29;
/// Bits of the flags of an item that tell its type.
const TYPE_MASK: u32 = 3 << 1;
const TEXT: u32 = 0;
const BINARY: u32 = 1 << 1;
const FRONT_COVER: &str = "Cover Art (Front)";
const BACK_COVER: &str = "Cover Art (Back)";
const COVER_PREFIX: &str = "cover art";

#[derive(Debug, Clone)]
struct Item {
    name: String,
    flags: u32,
    value: Shared,
}

#[derive(Debug, Clone, Default)]
pub(super) struct ApeTag {
    items: Vec<Item>,
    /// Whether chapters may get a new cue sheet, because no other tag of the file has a better place for them.
    pub(super) is_alone: bool,
}

impl ApeTag {
    /// The whole tag, with its footer and perhaps a header.
    pub(super) fn parse(whole: &Shared, offset: u64, cancel: &Cancel) -> Result<Self> {
        let data = whole.bytes();
        let damaged = || Error::damaged("an APE tag is broken", offset);
        let (rest, footer) = data.split_last_chunk::<FOOTER_BYTES>().ok_or_else(damaged)?;
        let mut footer = ByteReader::new(
            footer,
            offset + rest.len() as u64,
            Endian::Little,
            "the footer of an APE tag",
        );
        footer.bytes(MARKER.len() + 2 * size_of::<u32>())?;
        let count = footer.u32()?;
        let (header, items) = if data.starts_with(MARKER) {
            rest.split_at_checked(FOOTER_BYTES).ok_or_else(damaged)?
        } else {
            (&[] as &[u8], rest)
        };
        let mut reader = ByteReader::new(
            items,
            offset + header.len() as u64,
            Endian::Little,
            "an item of an APE tag",
        );
        let mut found = Vec::new();
        if count as usize > MAX_ITEMS {
            return Err(Error::limit("the number of items of an APE tag", MAX_ITEMS).at_offset(offset));
        }
        for _ in 0..count {
            cancel.check()?;
            let (len, flags) = (reader.u32()?, reader.u32()?);
            let start = reader.offset() - offset - header.len() as u64;
            let name = until_zero(items.get(start as usize..).unwrap_or_default());
            reader.bytes(name.len() + 1)?;
            found.push(Item {
                name: from_utf8_or_latin1(name),
                flags,
                value: whole.part(reader.bytes(len as usize)?),
            });
        }
        Ok(Self {
            items: found,
            is_alone: false,
        })
    }

    /// Nothing when there are no items.
    pub(super) fn render(&self) -> Parts {
        if self.items.is_empty() {
            return Parts::default();
        }
        let mut body = Parts::default();
        for item in &self.items {
            body.push(&(item.value.bytes().len() as u32).to_le_bytes());
            body.push(&item.flags.to_le_bytes());
            body.push(item.name.as_bytes());
            body.push(&[0]);
            body.push_shared(&item.value);
        }
        let edge = |flags: u32| {
            let mut edge = MARKER.to_vec();
            let size = (body.len() + FOOTER_BYTES) as u32;
            for number in [VERSION, size, self.items.len() as u32, flags] {
                edge.extend(number.to_le_bytes());
            }
            edge.extend([0; 8]);
            edge
        };
        let mut data = Parts::default();
        data.push(&edge(HAS_HEADER | IS_HEADER));
        data.append(&body);
        data.push(&edge(HAS_HEADER));
        data
    }
}

fn is_cover(name: &str) -> bool {
    name.get(..COVER_PREFIX.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(COVER_PREFIX))
}

/// Whether an item is a cue sheet that can be read.
fn is_sheet(item: &Item) -> bool {
    item.name.eq_ignore_ascii_case(cue_sheet::FIELD)
        && item.flags & TYPE_MASK != BINARY
        && item.value.bytes().len() <= MAX_TEXT
}

impl TagStore for ApeTag {
    fn format(&self) -> TagFormat {
        TagFormat::Ape
    }

    fn fields(&self, cancel: &Cancel) -> Result<Vec<Field>> {
        let mut fields = Vec::new();
        let is_text = |item: &&Item| item.flags & TYPE_MASK != BINARY && item.value.bytes().len() <= MAX_TEXT;
        for item in self.items.iter().filter(is_text) {
            for value in item.value.bytes().split(|&byte| byte == 0).take(MAX_ITEMS) {
                cancel.check()?;
                let key = TagKey::of_name(&item.name);
                push_field(&mut fields, key, &item.name, from_utf8_or_latin1(value));
            }
        }
        Ok(fields)
    }

    fn pictures(&self, cancel: &Cancel) -> Result<Vec<Picture>> {
        let covers = self.items.iter().filter(|item| is_cover(&item.name));
        covers
            .filter_map(|item| {
                // The name of a file comes first.
                let value = item.value.bytes();
                let data = value.get(until_zero(value).len() + 1..)?;
                Some(cancel.copy_of(data).map(|data| {
                    let mut picture = Picture::front(data);
                    if item.name.eq_ignore_ascii_case(BACK_COVER) {
                        picture.kind = Picture::BACK_COVER;
                    }
                    picture
                }))
            })
            .collect()
    }

    /// Only those of a cue sheet, there is no other way to write them.
    fn chapters(&self, cancel: &Cancel) -> Result<Vec<Chapter>> {
        match self.items.iter().find(|item| is_sheet(item)) {
            Some(sheet) => cue_sheet::chapters(&from_utf8_or_latin1(sheet.value.bytes()), cancel),
            None => Ok(Vec::new()),
        }
    }

    fn remove(&mut self, key: &TagKey, cancel: &Cancel) -> Result<()> {
        retain(&mut self.items, cancel, |item| {
            Ok(!TagKey::of_name(&item.name).is_same(key))
        })
    }

    fn add(&mut self, key: &TagKey, values: &[String]) {
        let own_name = key
            .names()
            .map(|names| names.ape)
            .or_else(|| key.free().map(FreeName::ape));
        let name = own_name.map_or_else(|| key.to_string(), str::to_owned);
        if (2..=255).contains(&name.len()) && name.bytes().all(|byte| matches!(byte, b' '..=b'~')) {
            self.items.push(Item {
                name,
                flags: TEXT,
                value: values.join("\0").into_bytes().into(),
            });
        }
    }

    fn set_pictures(&mut self, pictures: &[Picture], cancel: &Cancel) -> Result<()> {
        self.items.retain(|item| !is_cover(&item.name));
        let back = pictures.iter().find(|picture| picture.kind == Picture::BACK_COVER);
        let front = pictures.iter().find(|picture| picture.kind != Picture::BACK_COVER);
        for (name, picture) in [(FRONT_COVER, front), (BACK_COVER, back)] {
            let Some(picture) = picture else { continue };
            let mut value = format!("{name}.{}\0", picture.extension()).into_bytes();
            value.reserve_exact(picture.data.len());
            cancel.copy(&picture.data, &mut value)?;
            self.items.push(Item {
                name: name.to_owned(),
                flags: BINARY,
                value: value.into(),
            });
        }
        Ok(())
    }

    fn set_chapters(&mut self, chapters: &[Chapter], cancel: &Cancel) -> Result<()> {
        let place = self.items.iter().position(is_sheet);
        if chapters.is_empty() {
            self.items.retain(|item| !is_sheet(item));
            return Ok(());
        }
        let old = place.and_then(|place| self.items.get_mut(place));
        if let Some(item) = old {
            let sheet = cue_sheet::with_songs(&from_utf8_or_latin1(item.value.bytes()), chapters, cancel)?;
            item.value = sheet.into_bytes().into();
        } else if self.is_alone {
            self.items.push(Item {
                name: cue_sheet::FIELD_OF_APE.to_owned(),
                flags: TEXT,
                value: cue_sheet::with_songs("", chapters, cancel)?.into_bytes().into(),
            });
        }
        Ok(())
    }

    fn clear(&mut self) {
        self.items.clear();
    }

    /// Other programs read the total of the movements only under a name of its own.
    fn joins_totals(&self, number: &TagKey) -> bool {
        *number != TagKey::MovementNumber
    }
}
