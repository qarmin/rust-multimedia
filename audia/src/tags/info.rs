//! The list INFO of RIFF and the summary list of Wave64, which has the same names but other texts.

use super::{
    Field, Picture, TagFormat, TagKey,
    data::{MAX_ITEMS, MAX_TEXT, Parts, Shared, retain},
    free_names::FreeName,
    store::{TagStore, push_field},
    text::{from_latin1, from_utf8_or_latin1, from_utf16, until_zero},
};
use crate::{
    bytes::ByteReader,
    control::Cancel,
    error::{Error, Result},
    media::Endian,
};

pub(super) const FORM: &[u8; 4] = b"INFO";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// Texts of single bytes, padded to an even length.
    Info(Endian),
    /// Behind the number of items, with texts in UTF-16.
    Summary,
}

impl Form {
    const fn endian(self) -> Endian {
        match self {
            Self::Info(endian) => endian,
            Self::Summary => Endian::Little,
        }
    }

    fn text(self, value: &[u8]) -> String {
        match self {
            Self::Info(_) => from_utf8_or_latin1(until_zero(value)),
            Self::Summary => {
                let text = from_utf16(value, Endian::Little);
                text.split('\0').next().unwrap_or_default().to_owned()
            }
        }
    }

    /// With a zero at the end.
    fn value(self, text: &str) -> Vec<u8> {
        match self {
            Self::Info(_) => [text.as_bytes(), &[0]].concat(),
            Self::Summary => text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect(),
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct InfoList {
    form: Form,
    items: Vec<([u8; 4], Shared)>,
}

impl InfoList {
    /// `data` stands behind the letters `INFO`.
    pub(super) fn parse(whole: &Shared, offset: u64, endian: Endian) -> Result<Self> {
        let mut reader = ByteReader::new(whole.bytes(), offset, endian, "the list INFO");
        let mut items = Vec::new();
        while reader.left() > 1 {
            let id = reader.array()?;
            // Some programs always reserve the same room, and fill it with zeros or leave in it what was there.
            if id == [0; 4] {
                break;
            }
            let len = reader.u32()? as usize;
            if items.len() == MAX_ITEMS {
                return Err(Error::limit("the number of items of the list INFO", MAX_ITEMS).at_offset(offset));
            }
            items.push((id, whole.part(reader.bytes(len)?)));
            if !len.is_multiple_of(2) && reader.left() > 0 {
                reader.bytes(1)?;
            }
        }
        Ok(Self {
            form: Form::Info(endian),
            items,
        })
    }

    /// The body of the chunk in Wave64. What follows the told number of items is left out.
    pub(super) fn parse_summary(whole: &Shared, offset: u64) -> Result<Self> {
        let mut reader = ByteReader::new(whole.bytes(), offset, Endian::Little, "the summary list");
        let count = reader.u32()? as usize;
        if count > MAX_ITEMS {
            return Err(Error::limit("the number of items of the summary list", MAX_ITEMS).at_offset(offset));
        }
        let mut list = Self::new_summary();
        for _ in 0..count {
            let (id, len) = (reader.array()?, reader.u32()? as usize);
            list.items.push((id, whole.part(reader.bytes(len)?)));
        }
        Ok(list)
    }

    pub(super) const fn new_summary() -> Self {
        Self {
            form: Form::Summary,
            items: Vec::new(),
        }
    }

    #[cfg(feature = "avi")]
    pub(super) const fn new(endian: Endian) -> Self {
        Self {
            form: Form::Info(endian),
            items: Vec::new(),
        }
    }

    /// Puts zeros behind the last text, which do not count.
    #[cfg(feature = "avi")]
    pub(super) fn lengthen_last(&mut self, zeros: usize) {
        if let Some((_, value)) = self.items.last_mut() {
            let mut longer = value.bytes().to_vec();
            longer.resize(longer.len() + zeros, 0);
            *value = longer.into();
        }
    }

    /// Body of the chunk, nothing when there are no items.
    pub(super) fn render(&self) -> Parts {
        let mut data = Parts::default();
        if self.items.is_empty() {
            return data;
        }
        let bytes_of = |number: u32| match self.form.endian() {
            Endian::Little => number.to_le_bytes(),
            Endian::Big => number.to_be_bytes(),
        };
        match self.form {
            Form::Info(_) => data.push(FORM),
            Form::Summary => data.push(&bytes_of(self.items.len() as u32)),
        }
        for (id, value) in &self.items {
            data.push(id);
            let len = value.bytes().len() as u32;
            data.push(&bytes_of(len));
            data.push_shared(value);
            if self.form != Form::Summary && !len.is_multiple_of(2) {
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
    TagKey::find(|names| names.info == Some(id))
        .or_else(|| FreeName::find(|free| free.info == Some(id)).map(FreeName::key))
        .unwrap_or_else(|| TagKey::Custom(from_latin1(&id)))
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
                self.form.text(value.bytes()),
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
        let own_id = key.names().and_then(|names| names.info);
        if let Some(id) = own_id.or_else(|| key.free()?.info) {
            let value = self.form.value(&values.join("; "));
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
