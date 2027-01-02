//! Codes of different lengths, found with tables.

#![expect(clippy::indexing_slicing, reason = "the tables have an entry for every code")]

use alloc::{vec, vec::Vec};

use crate::bits::BitReader;

/// Longest code that one step of a lookup covers.
const ROOT_BITS: u32 = 9;
/// Marks an entry that leads to a second table. The other bits are the place of that table, which starts with its width in bits.
const LINK: u16 = 1 << 15;

/// Finds a code by the bits that come next.
#[derive(Debug)]
pub(crate) struct Codebook<const VALUE_BITS: u32> {
    /// A code of up to `ROOT_BITS` bits is found in the first part, longer ones in another part. Entries have the form of the lists of codes below.
    entries: Vec<u16>,
}

impl<const VALUE_BITS: u32> Codebook<VALUE_BITS> {
    /// `codes` lists all codes in their order as bits, the length above the bits of the value. No code is missing, so the lengths tell the codes.
    pub(crate) fn new(codes: &[u16]) -> Self {
        let mut entries = vec![0; 1 << ROOT_BITS];
        // place of each code in a table for the longest codes possible
        const FULL_BITS: u32 = 24;
        let mut place = 0_u32;
        let mut first = 0;
        while first < codes.len() {
            let len = u32::from(codes[first] >> VALUE_BITS);
            let root = (place >> (FULL_BITS - ROOT_BITS)) as usize;
            if len <= ROOT_BITS {
                entries[root..root + (1 << (ROOT_BITS - len))].fill(codes[first]);
                place += 1 << (FULL_BITS - len);
                first += 1;
                continue;
            }
            // all codes that start with the same bits
            let end_place = ((root + 1) as u32) << (FULL_BITS - ROOT_BITS);
            let mut end = first;
            let mut scan = place;
            while scan < end_place {
                scan += 1 << (FULL_BITS - u32::from(codes[end] >> VALUE_BITS));
                end += 1;
            }
            let group = &codes[first..end];
            let longest = group.iter().map(|code| u32::from(code >> VALUE_BITS)).max();
            let width = longest.unwrap_or(len) - ROOT_BITS;
            entries[root] = LINK | entries.len() as u16;
            entries.push(width as u16);
            for &code in group {
                let rest = u32::from(code >> VALUE_BITS) - ROOT_BITS;
                entries.resize(
                    entries.len() + (1 << (width - rest)),
                    code - ((ROOT_BITS as u16) << VALUE_BITS),
                );
            }
            place = end_place;
            first = end;
        }
        Self { entries }
    }

    /// The same for codes that are followed by other bits, as many as `more` tells for a value. They are read together with the code.
    #[cfg(feature = "aac")]
    pub(crate) fn with_more(codes: &[u16], more: impl Fn(u16) -> u32) -> Self {
        let mut book = Self::new(codes);
        let mut place = 0;
        while place < book.entries.len() {
            // Behind the first part every table starts with its width.
            let (start, width) = if place == 0 {
                (0, ROOT_BITS)
            } else {
                (place + 1, u32::from(book.entries[place]))
            };
            let end = start + (1 << width);
            for entry in book.entries[start..end].iter_mut().filter(|entry| **entry & LINK == 0) {
                *entry += (more(*entry & ((1 << VALUE_BITS) - 1)) as u16) << VALUE_BITS;
            }
            place = end;
        }
        book
    }

    /// Reads a code; the reader has to hold enough bits.
    #[inline(always)]
    pub(crate) fn read(&self, reader: &mut BitReader<'_>) -> u16 {
        self.read_with_len(reader).0
    }

    /// Reads a code and returns also how many bits it has.
    #[inline(always)]
    pub(crate) fn read_with_len(&self, reader: &mut BitReader<'_>) -> (u16, u32) {
        let mut before = 0;
        let mut entry = self.entries[reader.peek(ROOT_BITS) as usize];
        if entry & LINK != 0 {
            reader.skip(ROOT_BITS);
            before = ROOT_BITS;
            let place = usize::from(entry & !LINK);
            let width = u32::from(self.entries[place]);
            entry = self.entries[place + 1 + reader.peek(width) as usize];
        }
        let len = u32::from(entry >> VALUE_BITS);
        reader.skip(len);
        (entry & ((1 << VALUE_BITS) - 1), before + len)
    }

    /// Writes every code of a list and reads it again.
    #[cfg(test)]
    pub(crate) fn assert_complete(codes: &[u16]) {
        let book = Self::new(codes);
        let mut place = 0_u64;
        for &code in codes {
            let len = u32::from(code >> VALUE_BITS);
            let data = (place << 40).to_be_bytes();
            let mut reader = BitReader::new(&data);
            reader.refill();
            assert_eq!(book.read(&mut reader), code & ((1 << VALUE_BITS) - 1));
            assert_eq!(reader.position(), len as usize);
            place += 1 << (24 - len);
        }
        assert_eq!(place, 1 << 24, "codes are missing");
    }
}
