//! The chunk `DIIN` of DSDIFF: artist and title of the edited master, next to chunks that are kept as they are.

use super::{
    Field, Picture, TagFormat, TagKey,
    data::{MAX_TEXT, retain},
    store::TagStore,
    text::{from_latin1, from_utf8_or_latin1, until_zero},
};
use crate::{
    bytes::ByteReader,
    control::Cancel,
    error::{Error, Result},
    media::Endian,
};

const TEXTS: [([u8; 4], TagKey); 2] = [(*b"DIAR", TagKey::Artist), (*b"DITI", TagKey::Title)];
/// In front of a text stands how many bytes it has.
const COUNT_BYTES: usize = 4;

fn key_of(id: [u8; 4]) -> Option<&'static TagKey> {
    TEXTS.iter().find(|(known, _)| *known == id).map(|(_, key)| key)
}

#[derive(Debug, Clone)]
struct Item {
    id: [u8; 4],
    body: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct MasterInfo {
    items: Vec<Item>,
}

impl MasterInfo {
    /// The body of the chunk, which begins at `offset`.
    pub(super) fn parse(data: &[u8], offset: u64, cancel: &Cancel) -> Result<Self> {
        let mut reader = ByteReader::new(data, offset, Endian::Big, "the names in DSDIFF");
        let mut items = Vec::new();
        while reader.left() > 0 {
            cancel.check_step(items.len())?;
            let start = reader.offset();
            let id = reader.array()?;
            let len = usize::try_from(reader.u64()?).ok().filter(|&len| len <= reader.left());
            let len = len.ok_or_else(|| Error::damaged("a chunk in DIIN is longer than DIIN itself", start))?;
            let body = reader.bytes(len)?.to_vec();
            // The last one may lack it.
            reader.bytes((len % 2).min(reader.left()))?;
            items.push(Item { id, body });
        }
        Ok(Self { items })
    }

    pub(super) fn render(&self) -> Vec<u8> {
        let mut data = Vec::new();
        for Item { id, body } in &self.items {
            data.extend(id);
            data.extend((body.len() as u64).to_be_bytes());
            data.extend(body);
            if !body.len().is_multiple_of(2) {
                data.push(0);
            }
        }
        data
    }
}

impl TagStore for MasterInfo {
    fn format(&self) -> TagFormat {
        TagFormat::Dsdiff
    }

    fn fields(&self, cancel: &Cancel) -> Result<Vec<Field>> {
        let mut fields = Vec::new();
        for Item { id, body } in self.items.iter().filter(|item| item.body.len() <= MAX_TEXT) {
            cancel.check()?;
            let (Some(key), Some((&count, text))) = (key_of(*id), body.split_first_chunk::<COUNT_BYTES>()) else {
                continue;
            };
            let len = usize::try_from(u32::from_be_bytes(count)).unwrap_or(usize::MAX);
            let text = from_utf8_or_latin1(until_zero(text.get(..len).unwrap_or(text)));
            if !text.is_empty() {
                fields.push(Field {
                    key: key.clone(),
                    name: from_latin1(id),
                    value: text,
                });
            }
        }
        Ok(fields)
    }

    fn pictures(&self, _cancel: &Cancel) -> Result<Vec<Picture>> {
        Ok(Vec::new())
    }

    fn remove(&mut self, key: &TagKey, cancel: &Cancel) -> Result<()> {
        retain(&mut self.items, cancel, |item| Ok(key_of(item.id) != Some(key)))
    }

    fn add(&mut self, key: &TagKey, values: &[String]) {
        let Some((id, _)) = TEXTS.iter().find(|(_, known)| known == key) else {
            return;
        };
        let text = values.join("; ");
        let Ok(count) = u32::try_from(text.len()) else {
            return;
        };
        let body = [&count.to_be_bytes()[..], text.as_bytes()].concat();
        self.items.push(Item { id: *id, body });
    }

    fn set_pictures(&mut self, _pictures: &[Picture], _cancel: &Cancel) -> Result<()> {
        Ok(())
    }

    fn clear(&mut self) {
        self.items.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_read_and_written() {
        let cancel = Cancel::default();
        let data = b"DIAR\0\0\0\0\0\0\0\x07\0\0\0\x03one\0EMID\0\0\0\0\0\0\0\x02id";
        let mut info = MasterInfo::parse(data, 0, &cancel).unwrap();
        assert_eq!(info.render(), data);
        let fields = info.fields(&cancel).unwrap();
        assert_eq!(fields.len(), 1);
        assert_eq!((&fields[0].key, fields[0].value.as_str()), (&TagKey::Artist, "one"));
        info.remove(&TagKey::Artist, &cancel).unwrap();
        info.add(&TagKey::Title, &["a".to_owned(), "b".to_owned()]);
        info.add(&TagKey::Album, &["not there".to_owned()]);
        let expected = b"EMID\0\0\0\0\0\0\0\x02idDITI\0\0\0\0\0\0\0\x08\0\0\0\x04a; b";
        assert_eq!(info.render(), expected);
        MasterInfo::parse(&data[..18], 0, &cancel).unwrap_err();
    }
}
