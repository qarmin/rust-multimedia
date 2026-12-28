//! The chunks of AIFF with texts: name, author, copyright and annotations, each of them a chunk of its own, and the chunk with comments.

use std::ops::Range;

use super::{
    Field, Picture, TagFormat, TagKey,
    data::{MAX_TEXT, Shared, retain},
    store::TagStore,
    text::{from_latin1, from_utf8_or_latin1, until_zero},
};
use crate::{control::Cancel, error::Result};

const TEXTS: [([u8; 4], TagKey); 4] = [
    (*b"NAME", TagKey::Title),
    (*b"AUTH", TagKey::Artist),
    (*b"(c) ", TagKey::Copyright),
    (*b"ANNO", TagKey::Comment),
];

/// Several comments with their times. New ones become annotations.
const COMMENTS: [u8; 4] = *b"COMT";

fn key_of(id: [u8; 4]) -> Option<&'static TagKey> {
    if id == COMMENTS {
        return Some(&TagKey::Comment);
    }
    TEXTS.iter().find(|(known, _)| *known == id).map(|(_, key)| key)
}

pub(super) fn is_text(id: [u8; 4]) -> bool {
    key_of(id).is_some()
}

/// The texts of the chunk with comments, as far as it goes.
fn comments(body: &[u8]) -> impl Iterator<Item = &[u8]> {
    /// When it was written, and the number of the mark that it belongs to.
    const FIXED_BYTES: usize = 6;
    let (count, mut rest) = body
        .split_first_chunk()
        .map_or((0, body), |(&count, rest)| (u16::from_be_bytes(count), rest));
    (0..count).map_while(move |_| {
        let (&len, behind) = rest.get(FIXED_BYTES..)?.split_first_chunk()?;
        let len = usize::from(u16::from_be_bytes(len));
        let text = behind.get(..len)?;
        rest = behind.get(len.next_multiple_of(2)..).unwrap_or_default();
        Some(text)
    })
}

#[derive(Debug, Clone)]
pub(super) struct Text {
    pub(super) id: [u8; 4],
    /// Where the chunk is in the file, `None` for a new one.
    pub(super) place: Option<Range<u64>>,
    pub(super) body: Shared,
}

#[derive(Debug, Clone, Default)]
pub(super) struct AiffTexts {
    pub(super) items: Vec<Text>,
}

impl TagStore for AiffTexts {
    fn format(&self) -> TagFormat {
        TagFormat::Aiff
    }

    fn fields(&self, cancel: &Cancel) -> Result<Vec<Field>> {
        let mut fields = Vec::new();
        for Text { id, body, .. } in self.items.iter().filter(|item| item.body.bytes().len() <= MAX_TEXT) {
            cancel.check()?;
            let Some(key) = key_of(*id) else { continue };
            let mut push = |text: &[u8]| {
                fields.push(Field {
                    key: key.clone(),
                    name: from_latin1(id),
                    value: from_utf8_or_latin1(until_zero(text)),
                });
            };
            if *id == COMMENTS {
                comments(body.bytes()).for_each(push);
            } else {
                push(body.bytes());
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
        // Only annotations may be there several times.
        let texts = if *key == TagKey::Comment {
            values.to_vec()
        } else {
            vec![values.join("; ")]
        };
        self.items.extend(texts.into_iter().map(|text| Text {
            id: *id,
            place: None,
            body: text.into_bytes().into(),
        }));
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
    fn comments_are_read_as_far_as_they_go() {
        let body = b"\0\x02\0\0\0\x01\0\0\0\x03one\0\0\0\0\x02\0\x01\0\x03two\0";
        let read = |body| comments(body).collect::<Vec<_>>();
        assert_eq!(read(body), [&b"one"[..], b"two"]);
        assert_eq!(read(&body[..body.len() - 1]), [&b"one"[..], b"two"]);
        assert_eq!(read(&body[..body.len() - 2]), [b"one"]);
        assert!(read(b"\xff\xff").is_empty());
        assert!(read(b"").is_empty());
    }
}
