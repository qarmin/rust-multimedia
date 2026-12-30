//! Finds the wrong byte that the checksum of a cluster gives away, the CRC-32 of RFC 8794 section 11.3.1.

use std::borrow::Cow;

use super::{
    MkvDemuxer,
    element::{Element, MAX_HEADER_BYTES},
};
use crate::error::Result;

/// One wrong byte of the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Correction {
    offset: usize,
    /// The bits that are wrong.
    difference: u8,
}

impl Correction {
    /// Of data that begins at `start` in the file and does not fit its checksum. `None` when more is wrong than one
    /// byte, or when a wrong guess would be too likely: every byte has 255 ways to be wrong, of which one in 2^32 fits
    /// by chance, so that in long data only a single bit is looked for.
    pub(super) fn find(data: &[u8], start: usize, stored: u32) -> Option<Self> {
        const MOST_FOR_BYTES: usize = 1 << 16;
        const MOST_FOR_BITS: usize = 1 << 21;
        if data.len() > MOST_FOR_BITS {
            return None;
        }
        // the checksum is linear, so this is the one of the damage alone
        let mut rest = stored ^ crc32fast::hash(data);
        for at in (0..data.len()).rev() {
            let value = BY_FIRST_BYTE.get((rest >> 24) as usize).copied()?;
            let entry = TABLE.get(usize::from(value)).copied()?;
            if rest == entry && value != 0 && (data.len() <= MOST_FOR_BYTES || value.is_power_of_two()) {
                return Some(Self {
                    offset: start + at,
                    difference: value,
                });
            }
            // back over one byte
            rest = (rest ^ entry) << 8 | u32::from(value);
        }
        None
    }

    /// The place of the wrong byte in the file, and what it should be.
    pub(super) fn right_byte(self, data: &[u8]) -> Option<(usize, u8)> {
        Some((self.offset, data.get(self.offset)? ^ self.difference))
    }

    /// The right data when the wrong byte is part of this, which begins at `start` in the file.
    pub(super) fn apply(self, data: &[u8], start: usize) -> Option<Vec<u8>> {
        let at = self.offset.checked_sub(start).filter(|&at| at < data.len())?;
        let mut corrected = data.to_vec();
        *corrected.get_mut(at)? ^= self.difference;
        Some(corrected)
    }
}

impl<'a> MkvDemuxer<'a> {
    /// The element at this place of the current cluster, as it was written.
    pub(super) fn element_in_cluster(&self, offset: usize) -> Result<Element> {
        let data = self.data;
        let end = data.len().min(offset.saturating_add(MAX_HEADER_BYTES));
        let header = data.get(offset..end).unwrap_or_default();
        Element::from_header(&self.corrected(header, offset), offset)
    }

    /// The payload of an element of the current cluster, as it was written.
    pub(super) fn payload_in_cluster(&self, element: &Element) -> Cow<'a, [u8]> {
        self.corrected(element.payload(self.data), element.start)
    }

    /// Data of the current cluster that begins at `start` in the file, as it was written.
    pub(super) fn corrected<'d>(&self, data: &'d [u8], start: usize) -> Cow<'d, [u8]> {
        let correction = self.cursor.correction;
        let corrected = correction.and_then(|correction| correction.apply(data, start));
        corrected.map_or(Cow::Borrowed(data), Cow::Owned)
    }
}

#[expect(clippy::indexing_slicing, reason = "the index is below the length of the table")]
const TABLE: [u32; 256] = {
    /// With its bits in reverse.
    const POLYNOMIAL: u32 = 0xEDB8_8320;
    let mut table = [0; 256];
    let mut index = 0;
    while index < table.len() {
        let mut value = index as u32;
        let mut bit = 0;
        while bit < 8 {
            value = value >> 1 ^ if value & 1 == 1 { POLYNOMIAL } else { 0 };
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    table
};

/// Where the table has an entry that begins with a byte; no two entries begin with the same one.
#[expect(clippy::indexing_slicing, reason = "both indices are below 256")]
static BY_FIRST_BYTE: [u8; 256] = {
    let mut places = [0; 256];
    let mut index = 0;
    while index < TABLE.len() {
        places[(TABLE[index] >> 24) as usize] = index as u8;
        index += 1;
    }
    places
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_byte_is_found() {
        const START: usize = 100;
        let data: Vec<u8> = (0..70_000_u32).map(|value| ((value * 31) >> 3) as u8).collect();
        for (length, at, difference) in [
            (1, 0, 0x81),
            (300, 0, 1),
            (300, 299, 0xFF),
            (300, 7, 0x12),
            (70_000, 5, 4),
        ] {
            let whole = &data[..length];
            let mut damaged = whole.to_vec();
            damaged[at] ^= difference;
            let found = Correction::find(&damaged, START, crc32fast::hash(whole)).unwrap();
            let offset = START + at;
            assert_eq!(found, Correction { offset, difference });
            assert_eq!(found.apply(&damaged, START).unwrap(), whole);
            assert_eq!(found.apply(&damaged[at + 1..], offset + 1), None);
        }
        let mut damaged = data.clone();
        damaged[5] ^= 6;
        assert_eq!(Correction::find(&damaged, 0, crc32fast::hash(&data)), None);
        damaged.truncate(300);
        damaged[200] ^= 1;
        assert_eq!(Correction::find(&damaged, 0, crc32fast::hash(&data[..300])), None);
    }
}
