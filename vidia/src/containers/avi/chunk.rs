//! RIFF chunks and lists.

use crate::error::{Error, Result};

pub(super) type FourCc = [u8; 4];

pub(super) const RIFF: FourCc = *b"RIFF";
pub(super) const LIST: FourCc = *b"LIST";
pub(super) const IDX1: FourCc = *b"idx1";
pub(super) const JUNK: FourCc = *b"JUNK";
const HEADER: usize = 8;
const LIST_HEADER: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Chunk {
    pub(super) id: FourCc,
    /// What a `RIFF` or `LIST` holds.
    pub(super) list: Option<FourCc>,
    pub(super) offset: usize,
    pub(super) start: usize,
    /// May lie behind the end of the file.
    pub(super) end: usize,
}

impl Chunk {
    pub(super) fn read(data: &[u8], offset: usize) -> Result<Self> {
        let malformed = Error::Malformed {
            what: "RIFF chunk header",
            offset: offset as u64,
        };
        let rest = data.get(offset..).unwrap_or_default();
        let (Some(id), Some(size)) = (
            rest.first_chunk::<4>(),
            rest.get(4..).and_then(|rest| rest.first_chunk::<4>()),
        ) else {
            return Err(malformed);
        };
        if !id.iter().all(|byte| (b' '..=b'~').contains(byte)) {
            return Err(malformed);
        }
        let is_list = matches!(*id, RIFF | LIST);
        let list = rest
            .get(HEADER..)
            .and_then(|rest| rest.first_chunk::<4>())
            .filter(|_| is_list);
        Ok(Self {
            id: *id,
            list: list.copied(),
            offset,
            start: offset + if is_list { LIST_HEADER } else { HEADER },
            end: offset + HEADER + u32::from_le_bytes(*size) as usize,
        })
    }

    pub(super) const fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    /// Offset behind the chunk; odd sizes are padded.
    pub(super) const fn next(&self) -> usize {
        self.end + self.len() % 2
    }

    /// A chunk without a list, of which only the place and the size are known.
    pub(super) const fn of_size(offset: usize, size: usize) -> Self {
        let start = offset + HEADER;
        Self {
            id: [0; 4],
            list: None,
            offset,
            start,
            end: start + size,
        }
    }

    pub(super) fn payload<'a>(&self, data: &'a [u8]) -> &'a [u8] {
        data.get(self.start..self.end.min(data.len())).unwrap_or_default()
    }

    /// The readable chunks inside a list.
    pub(super) fn children<'a>(&self, data: &'a [u8]) -> impl Iterator<Item = Self> + use<'a> {
        let end = self.end.min(data.len());
        let mut position = self.start;
        std::iter::from_fn(move || {
            let chunk = (position < end).then(|| Self::read(data, position).ok())??;
            // some old programs left out the byte that fills up odd sizes
            let name = data.get(chunk.end..).and_then(|rest| rest.first_chunk::<4>());
            let is_unpadded = name.is_some_and(|name| matches!(*name, RIFF | LIST | IDX1 | JUNK));
            position = if is_unpadded { chunk.end } else { chunk.next() };
            Some(chunk)
        })
    }

    pub(super) fn child(&self, data: &[u8], id: FourCc) -> Option<Self> {
        self.children(data).find(|chunk| chunk.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_chunks_are_padded() {
        let data = b"LIST\x18\0\0\0movi00dc\x03\0\0\0abc\x0001wb\0\0\0\0";
        let list = Chunk::read(data, 0).unwrap();
        assert_eq!(list.list, Some(*b"movi"));
        let children: Vec<_> = list.children(data).map(|chunk| (chunk.id, chunk.len())).collect();
        assert_eq!(children, [(*b"00dc", 3), (*b"01wb", 0)]);
        Chunk::read(b"\x00\x01\x02\x03\0\0\0\0", 0).unwrap_err();
    }
}
