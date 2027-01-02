use core::ops::Range;

use crate::{error::Result, input::Input};

pub(crate) const MARKER: &[u8; 4] = b"OggS";
pub(crate) const HEADER_BYTES: usize = 27;
pub(crate) const MAX_SEGMENTS: usize = 255;
/// A segment of this length does not end its packet.
pub(crate) const FULL_SEGMENT: u8 = 255;
/// Number of the page.
#[cfg(feature = "tags")]
pub(crate) const SEQUENCE: Range<usize> = 18..22;
pub(crate) const CHECKSUM: Range<usize> = 22..26;
/// Of a whole page.
pub(crate) const MAX_BYTES: usize = HEADER_BYTES + MAX_SEGMENTS + MAX_SEGMENTS * FULL_SEGMENT as usize;
pub(crate) const NO_POSITION: i64 = -1;

pub(crate) const CONTINUED: u8 = 1;
pub(crate) const FIRST: u8 = 2;
pub(crate) const LAST: u8 = 4;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Page {
    pub(crate) offset: u64,
    flags: u8,
    /// Time in the unit of the codec at the end of the last packet that ends here, `None` when none does.
    pub(crate) position: Option<i64>,
    pub(crate) serial: u32,
    pub(crate) sequence: u32,
    checksum: u32,
    segments: [u8; MAX_SEGMENTS],
    segment_count: usize,
    body_bytes: usize,
}

/// A packet or a piece of one inside of a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Piece {
    /// Position in the source.
    pub(crate) offset: u64,
    pub(crate) len: usize,
    /// The packet ends with this piece.
    pub(crate) is_end: bool,
}

impl Page {
    /// `data` starts with the page and may be cut anywhere.
    fn parse(data: &[u8], offset: u64) -> Option<Self> {
        let (header, rest) = data.split_first_chunk::<HEADER_BYTES>()?;
        let [b'O', b'g', b'g', b'S', 0, flags, fields @ ..] = header else {
            return None;
        };
        let (position, fields) = fields.split_first_chunk()?;
        let (serial, fields) = fields.split_first_chunk()?;
        let (sequence, fields) = fields.split_first_chunk()?;
        let checksum = fields.first_chunk()?;
        let segment_count = usize::from(*header.last()?);
        let mut segments = [0; MAX_SEGMENTS];
        let stored = rest.get(..segment_count)?;
        segments.iter_mut().zip(stored).for_each(|(to, from)| *to = *from);
        Some(Self {
            offset,
            flags: *flags,
            position: Some(i64::from_le_bytes(*position)).filter(|&position| position != NO_POSITION),
            serial: u32::from_le_bytes(*serial),
            sequence: u32::from_le_bytes(*sequence),
            checksum: u32::from_le_bytes(*checksum),
            segments,
            segment_count,
            body_bytes: stored.iter().map(|&len| usize::from(len)).sum(),
        })
    }

    pub(crate) const fn bytes(&self) -> usize {
        HEADER_BYTES + self.segment_count + self.body_bytes
    }

    pub(crate) const fn end(&self) -> u64 {
        self.offset + self.bytes() as u64
    }

    pub(crate) const fn is_first(&self) -> bool {
        self.flags & FIRST != 0
    }

    pub(crate) const fn is_last(&self) -> bool {
        self.flags & LAST != 0
    }

    /// The page begins with the rest of a packet.
    pub(crate) const fn is_continued(&self) -> bool {
        self.flags & CONTINUED != 0
    }

    pub(crate) fn pieces(&self) -> impl Iterator<Item = Piece> + '_ {
        let mut offset = self.offset + (HEADER_BYTES + self.segment_count) as u64;
        let mut segments = self.segments.iter().take(self.segment_count);
        core::iter::from_fn(move || {
            let mut len = 0;
            let mut is_any = false;
            let mut is_end = false;
            for &segment in segments.by_ref() {
                is_any = true;
                len += usize::from(segment);
                if segment != FULL_SEGMENT {
                    is_end = true;
                    break;
                }
            }
            let piece = Piece { offset, len, is_end };
            offset += len as u64;
            is_any.then_some(piece)
        })
    }
}

/// The last pages of a stream, to recognize those that are in the file a second time.
#[derive(Debug, Default)]
pub(super) struct Recent([Option<(u32, u32)>; Self::PAGES]);

impl Recent {
    const PAGES: usize = 16;

    /// The checksum covers the number and the position of a page, so equal ones mean the same page.
    pub(super) fn contains(&self, page: &Page) -> bool {
        self.0.contains(&Some((page.sequence, page.checksum)))
    }

    pub(super) fn add(&mut self, page: &Page) {
        self.0.rotate_right(1);
        if let Some(newest) = self.0.first_mut() {
            *newest = Some((page.sequence, page.checksum));
        }
    }
}

/// What looks like a page, whatever its checksum says.
#[cfg(feature = "repair")]
pub(super) fn read_damaged(input: &mut Input<'_>, offset: u64) -> Result<Option<Page>> {
    let header = input.up_to(offset, HEADER_BYTES + MAX_SEGMENTS)?;
    Ok(Page::parse(header, offset))
}

/// The page at a place, `None` when there is none or its checksum is wrong.
pub(crate) fn read(input: &mut Input<'_>, offset: u64) -> Result<Option<Page>> {
    let header = input.up_to(offset, HEADER_BYTES + MAX_SEGMENTS)?;
    let Some(page) = Page::parse(header, offset) else {
        return Ok(None);
    };
    let data = input.up_to(offset, page.bytes())?;
    let is_right = data.len() == page.bytes() && has_right_checksum(data);
    Ok(is_right.then_some(page))
}

/// Finds the next page with a right checksum that begins in a part of the source.
pub(crate) fn find(input: &mut Input<'_>, part: Range<u64>) -> Result<Option<Page>> {
    const PART_BYTES: usize = 1 << 16;
    let mut offset = part.start;
    while offset < part.end {
        let data = input.up_to(offset, PART_BYTES)?;
        let len = data.len();
        let Some(place) = memchr::memmem::find(data, MARKER) else {
            if len < PART_BYTES {
                return Ok(None);
            }
            offset += (len - (MARKER.len() - 1)) as u64;
            continue;
        };
        offset += place as u64;
        if offset >= part.end {
            return Ok(None);
        }
        if let Some(page) = read(input, offset)? {
            return Ok(Some(page));
        }
        offset += 1;
    }
    Ok(None)
}

fn has_right_checksum(page: &[u8]) -> bool {
    let (Some(before), Some(stored), Some(after)) =
        (page.get(..CHECKSUM.start), page.get(CHECKSUM), page.get(CHECKSUM.end..))
    else {
        return false;
    };
    let crc = checksum(checksum(checksum(0, before), &[0; 4]), after);
    crc.to_le_bytes() == stored
}

/// CRC of 32 bits with the highest bit first, the polynomial of Ethernet and nothing inverted.
#[expect(clippy::indexing_slicing, reason = "the tables have an entry for every byte")]
pub(crate) fn checksum(mut crc: u32, data: &[u8]) -> u32 {
    const STEP: usize = 8;
    static TABLES: [[u32; 256]; STEP] = {
        const POLYNOMIAL: u32 = 0x04c1_1db7;
        let mut tables = [[0; 256]; STEP];
        let mut index = 0;
        while index < 256 {
            let mut crc = (index as u32) << 24;
            let mut bit = 0;
            while bit < 8 * STEP {
                crc = (crc << 1) ^ if crc >> 31 == 0 { 0 } else { POLYNOMIAL };
                bit += 1;
                if bit % 8 == 0 {
                    tables[bit / 8 - 1][index] = crc;
                }
            }
            index += 1;
        }
        tables
    };
    let (words, rest) = data.as_chunks::<STEP>();
    for word in words {
        let [a, b, c, d] = crc.to_be_bytes();
        crc = TABLES[7][usize::from(word[0] ^ a)]
            ^ TABLES[6][usize::from(word[1] ^ b)]
            ^ TABLES[5][usize::from(word[2] ^ c)]
            ^ TABLES[4][usize::from(word[3] ^ d)]
            ^ TABLES[3][usize::from(word[4])]
            ^ TABLES[2][usize::from(word[5])]
            ^ TABLES[1][usize::from(word[6])]
            ^ TABLES[0][usize::from(word[7])];
    }
    for &byte in rest {
        crc = (crc << 8) ^ TABLES[0][usize::from((crc >> 24) as u8 ^ byte)];
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_checksum() {
        assert_eq!(checksum(0, b"123456789"), 0x89a1_897f);
    }

    #[test]
    fn packets_are_cut_out_of_segments() {
        let mut data = [
            &b"OggS\0\x01"[..],
            &[5; 8],
            &[6; 4],
            &[7; 4],
            &[0; 4],
            &[5, 255, 10, 0, 255, 255],
        ]
        .concat();
        let page = Page::parse(&data, 100).unwrap();
        assert!(page.is_continued() && !page.is_first() && !page.is_last());
        let pieces: Vec<_> = page
            .pieces()
            .map(|piece| (piece.offset, piece.len, piece.is_end))
            .collect();
        assert_eq!(pieces, [(132, 265, true), (397, 0, true), (397, 510, false)]);
        data.truncate(30);
        assert!(Page::parse(&data, 0).is_none());
    }
}
