//! Pages of an Ogg stream (RFC 3533, section 6).

use std::{borrow::Cow, ops::Range};

use crate::{
    decoders::common::checksum::resume,
    error::{Error, Result},
};

pub(super) const CAPTURE: &[u8] = b"OggS";
const HEADER: usize = 27;
const VERSION_AT: usize = 4;
const CHECKSUM_AT: usize = 22;
/// Flags, position, serial and number, which tell nothing about where the content is.
const LABEL: Range<usize> = VERSION_AT + 1..CHECKSUM_AT;
/// A piece of this size goes on in the next one.
pub(super) const FULL_SEGMENT: u8 = 255;
/// Position of a page on which no packet ends.
const NO_PACKET_ENDS: u64 = u64::MAX;

#[derive(Debug, Clone, Copy)]
pub(super) struct Page<'a> {
    pub(super) start: usize,
    /// The first packet began on an earlier page.
    pub(super) is_continued: bool,
    /// A stream begins with this page.
    pub(super) is_first: bool,
    /// Position of the last packet that ends on this page, `None` when none does.
    pub(super) granule: Option<u64>,
    pub(super) serial: u32,
    pub(super) number: u32,
    checksum: u32,
    segments: &'a [u8],
    /// Position of the first data in the file.
    pub(super) body: usize,
    data: &'a [u8],
}

/// What a new page says about itself.
#[cfg(feature = "rewrite")]
#[derive(Debug, Clone, Copy)]
pub(super) struct Label {
    pub(super) is_continued: bool,
    pub(super) is_first: bool,
    pub(super) is_last: bool,
    /// `None` when no packet ends on the page.
    pub(super) granule: Option<u64>,
    pub(super) serial: u32,
    pub(super) number: u32,
}

#[cfg(feature = "rewrite")]
impl Label {
    /// The beginning of a page with these segments, whose data comes behind it.
    pub(super) fn header<'d>(&self, segments: &[u8], data: impl Iterator<Item = &'d [u8]>) -> Vec<u8> {
        let flags = u8::from(self.is_continued) | u8::from(self.is_first) << 1 | u8::from(self.is_last) << 2;
        let mut header = [CAPTURE, &[0, flags]].concat();
        header.extend(self.granule.unwrap_or(NO_PACKET_ENDS).to_le_bytes());
        header.extend(self.serial.to_le_bytes());
        header.extend(self.number.to_le_bytes());
        header.extend([0; size_of::<u32>()]);
        header.push(u8::try_from(segments.len()).unwrap_or(u8::MAX));
        header.extend_from_slice(segments);
        let sum = data.fold(resume(0, &header), resume);
        if let Some(field) = header.get_mut(CHECKSUM_AT..CHECKSUM_AT + size_of::<u32>()) {
            field.copy_from_slice(&sum.to_le_bytes());
        }
        header
    }
}

/// What makes a page whole again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Correction {
    /// Place of the byte in the file.
    pub(super) offset: usize,
    /// The bits that are wrong.
    difference: u8,
}

impl Correction {
    /// The part of a packet as it was written.
    pub(super) fn apply(self, data: &[u8], start: usize) -> Cow<'_, [u8]> {
        let place = self.offset.checked_sub(start).filter(|&at| at < data.len());
        let Some(place) = place.filter(|_| self.difference != 0) else {
            return Cow::Borrowed(data);
        };
        let mut corrected = data.to_vec();
        if let Some(byte) = corrected.get_mut(place) {
            *byte ^= self.difference;
        }
        Cow::Owned(corrected)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Condition {
    Whole,
    OneWrongByte(Correction),
    Damaged,
}

/// Part of a packet on one page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Part<'a> {
    pub(super) data: &'a [u8],
    pub(super) offset: usize,
    /// The packet ends with this part.
    pub(super) is_last: bool,
    /// No other packet ends on this page after it.
    pub(super) is_last_on_page: bool,
}

impl<'a> Page<'a> {
    pub(super) fn parse(file: &'a [u8], start: usize) -> Result<Self> {
        let offset = start as u64;
        let truncated = Error::Truncated {
            what: "Ogg page",
            offset: file.len() as u64,
        };
        let rest = file.get(start..).unwrap_or_default();
        if !rest.starts_with(CAPTURE) || rest.get(VERSION_AT).is_some_and(|&version| version != 0) {
            return Err(Error::Malformed {
                what: "Ogg: pages do not follow each other",
                offset,
            });
        }
        let Some((header, table)) = rest.split_first_chunk::<HEADER>() else {
            return Err(truncated);
        };
        let [.., count] = *header;
        let segments = table.get(..usize::from(count)).ok_or(truncated)?;
        let size: usize = segments.iter().map(|&size| usize::from(size)).sum();
        let body = start + HEADER + segments.len();
        let data = file.get(body..body + size).ok_or(Error::Truncated {
            what: "Ogg page",
            offset: file.len() as u64,
        })?;
        Ok(Self::new(header, start, segments, body, data))
    }

    fn new(header: &[u8; HEADER], start: usize, segments: &'a [u8], body: usize, data: &'a [u8]) -> Self {
        let &[
            _,
            _,
            _,
            _,
            _,
            flags,
            granule @ ..,
            s0,
            s1,
            s2,
            s3,
            n0,
            n1,
            n2,
            n3,
            c0,
            c1,
            c2,
            c3,
            _,
        ] = header;
        Self {
            start,
            is_continued: flags & 1 != 0,
            is_first: flags & 2 != 0,
            granule: Some(u64::from_le_bytes(granule)).filter(|&granule| granule != NO_PACKET_ENDS),
            serial: u32::from_le_bytes([s0, s1, s2, s3]),
            number: u32::from_le_bytes([n0, n1, n2, n3]),
            checksum: u32::from_le_bytes([c0, c1, c2, c3]),
            segments,
            body,
            data,
        }
    }

    /// Packets that end on this page.
    pub(super) fn packets(&self) -> usize {
        let ends = self.segments.iter().filter(|&&size| size < FULL_SEGMENT);
        ends.count()
    }

    /// The page as it was written, when the wrong byte is in front of its content.
    pub(super) fn corrected(self, file: &[u8], correction: Correction) -> Self {
        let header = file.get(self.start..).and_then(|page| page.first_chunk::<HEADER>());
        let Some(mut header) = header.copied() else {
            return self;
        };
        let place = correction.offset.checked_sub(self.start);
        let Some(byte) = place.and_then(|at| header.get_mut(at)) else {
            return self;
        };
        *byte ^= correction.difference;
        Self::new(&header, self.start, self.segments, self.body, self.data)
    }

    pub(super) const fn end(&self) -> usize {
        self.body + self.data.len()
    }

    /// What stands in front of the data when the stream has another number.
    #[cfg(feature = "rewrite")]
    pub(super) fn header_with(&self, serial: u32) -> Vec<u8> {
        let label = Label {
            is_continued: self.is_continued,
            is_first: self.is_first,
            is_last: false,
            granule: self.granule,
            serial,
            number: self.number,
        };
        label.header(self.segments, std::iter::once(self.data))
    }

    /// Compares the content with the checksum.
    pub(super) fn condition(&self, file: &[u8]) -> Condition {
        let page = file.get(self.start..self.end()).unwrap_or_default();
        let (before, rest) = page.split_at(CHECKSUM_AT.min(page.len()));
        let rest = rest.get(size_of::<u32>()..).unwrap_or_default();
        let sum = [before, &[0; size_of::<u32>()], rest].into_iter().fold(0, resume);
        let difference = sum ^ self.checksum;
        if difference == 0 {
            return Condition::Whole;
        }
        // the checksum itself may be what is wrong
        if difference.to_be_bytes().iter().filter(|&&byte| byte != 0).count() == 1 {
            return Condition::OneWrongByte(Correction {
                offset: self.start + CHECKSUM_AT,
                difference: 0,
            });
        }
        // other sizes would have led to other data
        let found = wrong_byte(difference, page.len())
            .filter(|(at, _)| LABEL.contains(at) || self.start + at >= self.body)
            .map(|(at, difference)| Correction {
                offset: self.start + at,
                difference,
            });
        found.map_or(Condition::Damaged, Condition::OneWrongByte)
    }

    /// The part that begins with this segment, and the segment behind it.
    pub(super) fn part(&self, segment: usize) -> Option<(Part<'a>, usize)> {
        let sum = |segments: &[u8]| segments.iter().map(|&size| usize::from(size)).sum::<usize>();
        let (before, rest) = self.segments.split_at_checked(segment)?;
        if rest.is_empty() {
            return None;
        }
        let end = rest.iter().position(|&size| size < FULL_SEGMENT).map(|last| last + 1);
        let (own, after) = rest.split_at_checked(end.unwrap_or(rest.len()))?;
        let start = sum(before);
        let part = Part {
            data: self.data.get(start..start + sum(own))?,
            offset: self.body + start,
            is_last: end.is_some(),
            is_last_on_page: after.iter().all(|&size| size == FULL_SEGMENT),
        };
        Some((part, segment + own.len()))
    }
}

/// The one byte of so many whose damage makes this difference of checksums, and what it differs in. The checksum is
/// linear, so the difference is that of the damage alone: from the end of the data on, it is taken back over one byte
/// after the other until a single wrong byte in front of them explains it.
fn wrong_byte(mut difference: u32, size: usize) -> Option<(usize, u8)> {
    for at in (0..size).rev() {
        let value = BY_LAST_BYTE.get((difference & 0xFF) as usize).copied()?;
        let entry = TABLE.get(usize::from(value)).copied()?;
        if entry == difference {
            return Some((at, value));
        }
        difference = u32::from(value) << 24 | (difference ^ entry) >> 8;
    }
    None
}

/// Where the table has an entry that ends with a byte; no two entries end with the same one.
#[expect(clippy::indexing_slicing, reason = "both indices are below 256")]
static BY_LAST_BYTE: [u8; 256] = {
    let mut places = [0; 256];
    let mut index = 0;
    while index < TABLE.len() {
        places[(TABLE[index] & 0xFF) as usize] = index as u8;
        index += 1;
    }
    places
};

#[expect(clippy::indexing_slicing, reason = "the index is below the length of the table")]
const TABLE: [u32; 256] = {
    const POLYNOMIAL: u32 = 0x04C1_1DB7;
    let mut table = [0; 256];
    let mut index = 0;
    while index < table.len() {
        let mut value = (index as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            value = value << 1 ^ if value >> 31 == 1 { POLYNOMIAL } else { 0 };
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    table
};

#[cfg(test)]
mod tests {
    use super::*;

    impl Page<'_> {
        fn label(&self) -> (bool, bool, Option<u64>, u32, u32) {
            (self.is_continued, self.is_first, self.granule, self.serial, self.number)
        }
    }

    #[test]
    fn packets_are_cut_at_short_segments() {
        let mut file = b"OggS\0\x02".to_vec();
        file.extend(7_u64.to_le_bytes());
        file.extend([1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 255, 3, 0, 255]);
        file.extend([9; 255 + 3 + 255]);
        let sum = resume(0, &file);
        file[CHECKSUM_AT..CHECKSUM_AT + 4].copy_from_slice(&sum.to_le_bytes());
        let page = Page::parse(&file, 0).unwrap();
        assert_eq!(page.condition(&file), Condition::Whole);
        assert_eq!((page.granule, page.serial, page.end()), (Some(7), 1, file.len()));
        let (part, next) = page.part(0).unwrap();
        assert_eq!(
            (part.data.len(), part.is_last, part.is_last_on_page),
            (258, true, false)
        );
        let (part, next) = page.part(next).unwrap();
        assert_eq!((part.data.len(), part.is_last, part.is_last_on_page), (0, true, true));
        let (part, next) = page.part(next).unwrap();
        assert_eq!((part.data.len(), part.is_last), (255, false));
        assert!(page.part(next).is_none());
        for (offset, difference) in [(page.body, 1), (file.len() - 1, 0x80), (300, 0xFF)] {
            let mut damaged = file.clone();
            damaged[offset] ^= difference;
            let condition = Page::parse(&damaged, 0).unwrap().condition(&damaged);
            let correction = Correction { offset, difference };
            assert_eq!(condition, Condition::OneWrongByte(correction));
            assert_eq!(*correction.apply(&damaged[290..], 290), file[290..]);
        }
        for offset in LABEL {
            let mut damaged = file.clone();
            damaged[offset] ^= 0x81;
            let found = Page::parse(&damaged, 0).unwrap();
            let Condition::OneWrongByte(correction) = found.condition(&damaged) else {
                panic!("byte {offset} was not found");
            };
            let found = found.corrected(&damaged, correction);
            assert_eq!(found.label(), page.label(), "{offset}");
        }
        // a size
        let mut damaged = file.clone();
        damaged[HEADER] ^= 1;
        assert_eq!(
            Page::parse(&damaged, 0).unwrap().condition(&damaged),
            Condition::Damaged
        );
        let mut damaged = file.clone();
        damaged[CHECKSUM_AT + 2] ^= 5;
        let condition = Page::parse(&damaged, 0).unwrap().condition(&damaged);
        assert!(matches!(condition, Condition::OneWrongByte(found) if found.difference == 0));
        damaged[40] ^= 1;
        assert_eq!(
            Page::parse(&damaged, 0).unwrap().condition(&damaged),
            Condition::Damaged
        );
        assert!(matches!(Page::parse(&file[..99], 0), Err(Error::Truncated { .. })));
    }
}
