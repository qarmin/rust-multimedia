//! The four encodings of text in ID3v2.

use super::{
    data::{MAX_ITEMS, MAX_TEXT},
    text::{from_latin1, from_utf8_or_latin1, from_utf16, to_latin1},
};
use crate::{control::Cancel, error::Result, media::Endian};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum Encoding {
    Latin1 = 0,
    /// With a mark of its byte order.
    Utf16 = 1,
    Utf16Big = 2,
    Utf8 = 3,
}

const LITTLE_MARK: [u8; 2] = [0xff, 0xfe];
const BIG_MARK: [u8; 2] = [0xfe, 0xff];

impl Encoding {
    pub(super) const fn of_byte(byte: u8) -> Self {
        match byte {
            1 => Self::Utf16,
            2 => Self::Utf16Big,
            3 => Self::Utf8,
            _ => Self::Latin1,
        }
    }

    pub(super) fn for_text(text: &str, has_utf8: bool) -> Self {
        if has_utf8 {
            Self::Utf8
        } else if to_latin1(text).is_some() {
            Self::Latin1
        } else {
            Self::Utf16
        }
    }

    const fn is_wide(self) -> bool {
        matches!(self, Self::Utf16 | Self::Utf16Big)
    }

    pub(super) fn bytes(self, text: &str) -> Vec<u8> {
        match self {
            Self::Latin1 => to_latin1(text).unwrap_or_default(),
            Self::Utf8 => text.as_bytes().to_vec(),
            Self::Utf16 => LITTLE_MARK
                .into_iter()
                .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
                .collect(),
            Self::Utf16Big => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        }
    }

    pub(super) fn terminated(self, text: &str) -> Vec<u8> {
        let mut bytes = self.bytes(text);
        bytes.extend_from_slice(if self.is_wide() { &[0, 0] } else { &[0] });
        bytes
    }
}

/// Texts with zeros between them, in front of them the encoding if wanted.
pub(super) fn encode(encoding: Encoding, texts: &[&str], has_byte: bool) -> Vec<u8> {
    let mut bytes = if has_byte { vec![encoding as u8] } else { Vec::new() };
    for (index, text) in texts.iter().enumerate() {
        if index > 0 {
            bytes.extend_from_slice(if encoding.is_wide() { &[0, 0] } else { &[0] });
        }
        bytes.extend(encoding.bytes(text));
    }
    bytes
}

/// The first text and what is behind the zero that ends it.
pub(super) fn split_text(encoding: Encoding, data: &[u8]) -> (&[u8], &[u8]) {
    let width = if encoding.is_wide() { 2 } else { 1 };
    let searched = data.get(..MAX_TEXT).unwrap_or(data);
    let count = searched
        .chunks(width)
        .position(|unit| unit.iter().all(|&byte| byte == 0));
    let end = count.map_or(data.len(), |count| count * width);
    let behind = data.get(end + width..).unwrap_or_default();
    (data.get(..end).unwrap_or(data), behind)
}

/// All texts, without empty ones at the end.
pub(super) fn decode(encoding: Encoding, mut data: &[u8], cancel: &Cancel) -> Result<Vec<String>> {
    let mut texts = Vec::new();
    // Only the first of several texts needs to have the mark.
    let mut endian = Endian::Big;
    while !data.is_empty() && texts.len() < MAX_ITEMS {
        cancel.check()?;
        let (mut text, behind) = split_text(encoding, data);
        texts.push(match encoding {
            Encoding::Latin1 => from_latin1(text),
            Encoding::Utf8 => from_utf8_or_latin1(text),
            Encoding::Utf16 | Encoding::Utf16Big => {
                if let Some(rest) = text.strip_prefix(&LITTLE_MARK) {
                    (endian, text) = (Endian::Little, rest);
                } else if let Some(rest) = text.strip_prefix(&BIG_MARK) {
                    (endian, text) = (Endian::Big, rest);
                }
                from_utf16(text, endian)
            }
        });
        data = behind;
    }
    while texts.len() > 1 && texts.last().is_some_and(String::is_empty) {
        texts.pop();
    }
    Ok(texts)
}
