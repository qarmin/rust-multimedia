//! The elements of EBML (RFC 8794): an identifier, a size and a body.

use alloc::vec::Vec;
use core::ops::Range;

use super::ids::{SEEK, SEEK_POSITION};
use crate::{
    error::{Error, Result},
    input::Input,
};

/// The longest header: 4 bytes of identifier, 8 of size.
pub(super) const MAX_HEADER_BYTES: usize = 12;
/// Far more than any master element without sound has.
const MAX_CHILDREN: usize = 1 << 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Element {
    pub(crate) id: u32,
    pub(crate) start: u64,
    pub(crate) body: u64,
    /// `None` when it was not known while the file was written.
    pub(crate) size: Option<u64>,
}

/// A number whose first bits tell its length. Returns it without the marker, and the length.
pub(super) fn number(data: &[u8]) -> Option<(u64, usize)> {
    let first = *data.first()?;
    let len = first.leading_zeros() as usize + 1;
    let bytes = data.get(..len).filter(|bytes| bytes.len() <= size_of::<u64>())?;
    let value = bytes.iter().fold(0, |value, &byte| value << 8 | u64::from(byte));
    Some((value & mask(len), len))
}

/// All bits of a number of `len` bytes, which also stands for an unknown size.
const fn mask(len: usize) -> u64 {
    (1 << (7 * len)) - 1
}

impl Element {
    /// `None` when the bytes are no header.
    pub(crate) fn parse(data: &[u8], start: u64) -> Option<Self> {
        const MAX_ID_BYTES: usize = 4;
        let id_len = data.first()?.leading_zeros() as usize + 1;
        let id = data.get(..id_len).filter(|id| id.len() <= MAX_ID_BYTES)?;
        let id = id.iter().fold(0, |id, &byte| id << 8 | u32::from(byte));
        let (size, size_len) = number(data.get(id_len..)?)?;
        Some(Self {
            id,
            start,
            body: start + (id_len + size_len) as u64,
            size: (size != mask(size_len)).then_some(size),
        })
    }

    /// Reads the header at the start of `place`, `None` when nothing is left.
    pub(crate) fn read(input: &mut Input<'_>, place: Range<u64>) -> Result<Option<Self>> {
        let left = place.end.saturating_sub(place.start).min(MAX_HEADER_BYTES as u64);
        let data = input.up_to(place.start, left as usize)?;
        if data.is_empty() {
            return Ok(None);
        }
        let element = Self::parse(data, place.start);
        element
            .map(Some)
            .ok_or_else(|| Error::damaged("no element of Matroska is here", place.start))
    }

    /// Where the element ends when its size is known.
    pub(crate) fn end(&self) -> Option<u64> {
        self.size.map(|size| self.body.saturating_add(size))
    }

    /// The body as far as `limit`.
    pub(super) fn place(&self, limit: u64) -> Range<u64> {
        self.body.min(limit)..self.end().unwrap_or(limit).min(limit)
    }

    /// Elements inside of this one. What is damaged ends the list.
    pub(super) fn children(&self, input: &mut Input<'_>, limit: u64) -> Result<Vec<Self>> {
        let mut place = self.place(limit);
        let mut children = Vec::new();
        while children.len() < MAX_CHILDREN {
            let child = match Self::read(input, place.clone()) {
                Ok(child) => child,
                Err(error) if error.is_damage() => None,
                Err(error) => return Err(error),
            };
            let Some(child) = child else { break };
            children.push(child);
            let Some(end) = child.end().filter(|&end| end < place.end) else {
                break;
            };
            place.start = end;
        }
        Ok(children)
    }

    /// Places in the file that a table of elements (`SeekHead`) leads to. Damaged entries are left out.
    pub(crate) fn places(&self, input: &mut Input<'_>, segment: u64, limit: u64) -> Result<Vec<u64>> {
        let mut places = Vec::new();
        for entry in self.children(input, limit)? {
            if entry.id != SEEK {
                continue;
            }
            for field in entry.children(input, limit)? {
                let is_whole = field.end().is_some_and(|end| end <= limit);
                if field.id == SEEK_POSITION && is_whole && field.size <= Some(size_of::<u64>() as u64) {
                    places.push(segment.saturating_add(field.uint(input)?));
                }
            }
        }
        Ok(places)
    }

    /// The whole body, for elements that are short in every sane file.
    pub(crate) fn bytes<'i>(&self, input: &'i mut Input<'_>) -> Result<&'i [u8]> {
        const MAX_BYTES: u64 = 1 << 24;
        const WHAT: &str = "the description of the sound";
        let size = self.size.filter(|&size| size <= MAX_BYTES);
        let size = size.ok_or_else(|| Error::damaged("an element of Matroska has a senseless size", self.start))?;
        input.exactly(self.body, size as usize, WHAT)
    }

    pub(super) fn uint(&self, input: &mut Input<'_>) -> Result<u64> {
        let bytes = self.bytes(input)?;
        Ok(bytes.iter().fold(0, |value, &byte| value << 8 | u64::from(byte)))
    }

    pub(super) fn int(&self, input: &mut Input<'_>) -> Result<i64> {
        let bits = self.size.unwrap_or(0).min(8) as u32 * 8;
        let value = self.uint(input)?;
        // The highest bit that is there is the sign.
        Ok(value.checked_shl(u64::BITS - bits).unwrap_or(0).cast_signed() >> (u64::BITS - bits).min(63))
    }

    pub(super) fn float(&self, input: &mut Input<'_>) -> Result<f64> {
        let value = self.uint(input)?;
        Ok(match self.size {
            Some(4) => f64::from(f32::from_bits(value as u32)),
            Some(8) => f64::from_bits(value),
            _ => 0.0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_of_every_length() {
        let parse = |data: &[u8]| Element::parse(data, 100).map(|element| (element.id, element.body, element.size));
        assert_eq!(parse(&[0xa3, 0x81]), Some((0xa3, 102, Some(1))));
        assert_eq!(parse(&[0x42, 0x86, 0x40, 5]), Some((0x4286, 104, Some(5))));
        assert_eq!(parse(&[0x1f, 0x43, 0xb6, 0x75, 0xff]), Some((0x1f43_b675, 105, None)));
        let long = [0xec, 1, 0, 0, 0, 0, 0, 0, 7];
        assert_eq!(parse(&long), Some((0xec, 109, Some(7))));
        assert_eq!(parse(&[0xec, 1, 0, 0]), None);
        assert_eq!(parse(&[0, 0x81]), None);
        assert_eq!(parse(&[8, 0x81, 0, 0, 0, 0]), None);
        assert_eq!(parse(&[]), None);
    }
}
