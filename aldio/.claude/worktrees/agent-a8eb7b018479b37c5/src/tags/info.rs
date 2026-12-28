//! The list INFO of RIFF.

use super::{
    Field, Picture, TagFormat, TagKey,
    data::{MAX_ITEMS, MAX_TEXT, Parts, Shared, retain},
    store::{TagStore, push_field},
    text::{from_latin1, from_utf8_or_latin1, until_zero},
};
use crate::{
    bytes::ByteReader,
    control::Cancel,
    error::{Error, Result},
    media::Endian,
};

pub(super) const FORM: &[u8; 4] = b"INFO";

#[derive(Debug, Clone)]
pub(super) struct InfoList {
    endian: Endian,
    items: Vec<([u8; 4], Shared)>,
}

impl InfoList {
    /// `data` stands behind the letters `INFO`.
    pub(super) fn parse(whole: &Shared, offset: u64, endian: Endian) -> Result<Self> {
        let mut reader = ByteReader::new(whole.bytes(), offset, endian, "the list INFO");
        let mut items = Vec::new();
        while reader.left() > 1 {
            let (id, len) = (reader.array()?, reader.u32()? as usize);
            if items.len() == MAX_ITEMS {
                return Err(Error::limit("the number of items of the list INFO", MAX_ITEMS).at_offset(offset));
            }
            items.push((id, whole.part(reader.bytes(len)?)));
            if len % 2 != 0 && reader.left() > 0 {
                reader.bytes(1)?;
            }
        }
        Ok(Self { endian, items })
    }

    /// Body of the chunk `LIST`, nothing when there are no items.
    pub(super) fn render(&self) -> Parts {
        let mut data = Parts::default();
        if self.items.is_empty() {
            return data;
        }
        data.push(FORM);
        for (id, value) in &self.items {
            data.push(id);
            let len = value.bytes().len() as u32;
            data.push(&match self.endian {
                Endian::Little => len.to_le_bytes(),
                Endian::Big => len.to_be_bytes(),
            });
            data.push_shared(value);
            if !len.is_multiple_of(2) {
                data.push(&[0]);
            }
        }
        data
    }
}

fn key_of(id: [u8; 4]) -> TagKey {
    const OTHER_TRACK: [u8; 4] = *b"ITRK";
    if id == OTHER_TRACK {
        return TagKey::TrackNumber;
    }
    TagKey::find(|names| names.info == Some(id)).unwrap_or_else(|| TagKey::Custom(from_latin1(&id)))
}

impl TagStore for InfoList {
    fn format(&self) -> TagFormat {
        TagFormat::RiffInfo
    }

    fn fields(&self, cancel: &Cancel) -> Result<Vec<Field>> {
        let mut fields = Vec::new();
        for (id, value) in self.items.iter().filter(|(_, value)| value.bytes().len() <= MAX_TEXT) {
            cancel.check()?;
            push_field(
                &mut fields,
                key_of(*id),
                &from_latin1(id),
                from_utf8_or_latin1(until_zero(value.bytes())),
            );
        }
        Ok(fields)
    }

    fn pictures(&self, _cancel: &Cancel) -> Result<Vec<Picture>> {
        Ok(Vec::new())
    }

    fn remove(&mut self, key: &TagKey, cancel: &Cancel) -> Result<()> {
        retain(&mut self.items, cancel, |(id, _)| Ok(!key_of(*id).is_same(key)))
    }

    fn add(&mut self, key: &TagKey, values: &[String]) {
        if let Some(id) = key.names().and_then(|names| names.info) {
            let mut value = values.join("; ").into_bytes();
            value.push(0);
            self.items.push((id, value.into()));
        }
    }

    fn set_pictures(&mut self, _pictures: &[Picture], _cancel: &Cancel) -> Result<()> {
        Ok(())
    }

    fn clear(&mut self) {
        self.items.clear();
    }
}
