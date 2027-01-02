//! Wrong bits that the checksums of the chunks tell: a CRC of 32 bits leads back to a single wrong byte of a chunk, and in
//! a chunk that is not too long to two wrong bits.

use super::{
    super::{CRC_TABLES, Chunks, SIGNATURE, be32, crc32},
    IDAT, IEND, IHDR, RawOptions, decode_rows,
};
use crate::{Limits, prelude::*};

const LENGTH_LEN: usize = 4;
const KIND_LEN: usize = 4;
const CRC_LEN: usize = 4;
/// Two wrong bits are looked for in chunks up to this length: with more bits other pairs give the same checksum by chance.
const LONGEST_FOR_PAIRS: usize = 32 * 1024;
/// Every search for a pair sorts the checksums of all bits of a chunk.
const MOST_SEARCHES: usize = 400;
/// How often the picture is decoded to choose among several pairs.
const MOST_TRIALS: usize = 64;

/// The entry of `CRC_TABLES[0]` with this high byte: no two of them share it.
const ENTRY_OF: [u8; 256] = {
    let mut entries = [0; 256];
    let mut entry = 0;
    while entry < 256 {
        entries[(CRC_TABLES[0][entry] >> 24) as usize] = entry as u8;
        entry += 1;
    }
    entries
};

/// What is wrong in a chunk, as bits counted from its name on; those behind its content belong to the checksum.
type Pair = [usize; 2];

struct Chunk {
    /// Where its name begins.
    start: usize,
    /// Of the name and the content.
    len: usize,
}

impl Chunk {
    fn checked<'a>(&self, file: &'a [u8]) -> Option<(&'a [u8], u32)> {
        let end = self.start + self.len;
        let stored = file.get(end..end + CRC_LEN)?;
        let data = &file[self.start..end];
        let stored = u32::from_be_bytes([stored[0], stored[1], stored[2], stored[3]]);
        Some((data, stored ^ crc32(&[data])))
    }

    fn flip(&self, file: &mut [u8], pair: Pair) {
        for bit in pair {
            file[self.start + bit / 8] ^= 1 << (bit % 8);
        }
    }

    fn holds_pixels(&self, file: &[u8]) -> bool {
        file[self.start..].starts_with(&IDAT)
    }
}

/// The checksum of a byte in front of a zero byte, from that of the two.
fn step_back(crc: u32) -> u32 {
    let entry = ENTRY_OF[(crc >> 24) as usize];
    (crc ^ CRC_TABLES[0][usize::from(entry)]) << 8 | u32::from(entry)
}

/// The place and the change of the only wrong byte that explains the difference of the checksums.
fn wrong_byte(len: usize, difference: u32) -> Option<(usize, u8)> {
    let mut rest = difference;
    for at in (0..len).rev() {
        rest = step_back(rest);
        if let Ok(change) = u8::try_from(rest) {
            return Some((at, change));
        }
    }
    None
}

/// All pairs of wrong bits that explain the difference of the checksums.
fn wrong_pairs(len: usize, difference: u32) -> Vec<Pair> {
    let mut bits = Vec::with_capacity((len + CRC_LEN) * 8);
    for bit in 0..u32::BITS {
        // the checksum is stored with its high byte first
        bits.push((
            1_u32 << bit,
            (len + CRC_LEN - 1) * 8 - bit as usize / 8 * 8 + bit as usize % 8,
        ));
    }
    let mut changes: [u32; 8] = core::array::from_fn(|bit| CRC_TABLES[0][1 << bit]);
    for at in (0..len).rev() {
        for (bit, change) in changes.iter_mut().enumerate() {
            bits.push((*change, at * 8 + bit));
            *change = CRC_TABLES[0][(*change & 0xFF) as usize] ^ (*change >> 8);
        }
    }
    bits.sort_unstable();
    let partner = |&(change, place): &(u32, usize)| {
        let wanted = change ^ difference;
        let found = bits.binary_search_by_key(&wanted, |bit| bit.0).ok()?;
        (bits[found].1 > place).then_some([place, bits[found].1])
    };
    bits.iter().filter_map(partner).collect()
}

/// Where the chunks are; a length that leads nowhere is replaced by the distance to the next chunk.
fn find_chunks(file: &mut [u8]) -> Vec<Chunk> {
    let mut found = Vec::new();
    let mut at = SIGNATURE.len();
    while let Some(len) = next_len(file, at) {
        file[at..at + LENGTH_LEN].copy_from_slice(&(len as u32).to_be_bytes());
        found.push(Chunk {
            start: at + LENGTH_LEN,
            len: KIND_LEN + len,
        });
        if file[at + LENGTH_LEN..].starts_with(&IEND) {
            break;
        }
        at += LENGTH_LEN + KIND_LEN + len + CRC_LEN;
    }
    found
}

fn next_len(file: &[u8], at: usize) -> Option<usize> {
    let head = file.get(at..at + LENGTH_LEN + KIND_LEN)?;
    let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    let kind = [head[4], head[5], head[6], head[7]];
    let chunks = Chunks {
        bytes: file,
        at,
        lenient: true,
    };
    if chunks.header_is_sound(len as usize, kind) {
        return Some(len as usize);
    }
    let next = chunks.find_chunk(at + LENGTH_LEN)?;
    let len = next.checked_sub(at + LENGTH_LEN + KIND_LEN + CRC_LEN)?;
    u32::try_from(len).is_ok().then_some(len)
}

/// Whether the size in the header is one that would be decoded at all.
pub(crate) fn is_within(file: &[u8], limits: &Limits) -> bool {
    let head = file.get(SIGNATURE.len() + LENGTH_LEN..).unwrap_or_default();
    let Some(size) = head.strip_prefix(&IHDR).and_then(<[u8]>::first_chunk::<8>) else {
        return true;
    };
    limits.check(be32(size, 0), be32(size, 4), 1, 1).is_ok()
}

/// Leading rows of the picture that can be read.
fn readable(file: &[u8], limits: &Limits) -> u32 {
    if !is_within(file, limits) {
        return 0;
    }
    let options = RawOptions {
        ignore_checksums: true,
        max_bytes: limits.max_bytes,
    };
    decode_rows(file, &options).map_or(0, |raw| raw.rows_recovered)
}

/// The file with every byte put right that the checksums tell, `None` when there is none or when less can be read then.
pub(crate) fn corrected(bytes: &[u8], limits: &Limits) -> Option<Vec<u8>> {
    let mut file = bytes.to_vec();
    let chunks = find_chunks(&mut file);
    let mut open = Vec::new();
    let mut searches = 0;
    for chunk in chunks {
        let Some((data, difference)) = chunk.checked(&file) else {
            continue;
        };
        if difference == 0 {
            continue;
        }
        if difference.is_power_of_two() {
            let crc = crc32(&[data]).to_be_bytes();
            let end = chunk.start + chunk.len;
            file[end..end + CRC_LEN].copy_from_slice(&crc);
        } else if let Some((at, change)) = wrong_byte(chunk.len, difference) {
            file[chunk.start + at] ^= change;
        } else if chunk.len <= LONGEST_FOR_PAIRS && searches < MOST_SEARCHES {
            searches += 1;
            let pairs = wrong_pairs(chunk.len, difference);
            if let [pair] = pairs[..] {
                chunk.flip(&mut file, pair);
            } else if !pairs.is_empty() && chunk.holds_pixels(&file) {
                open.push((chunk, pairs));
            }
        }
    }
    let mut trials = 0;
    for (chunk, pairs) in open {
        let mut best = (readable(&file, limits), None);
        for pair in pairs {
            if trials == MOST_TRIALS {
                break;
            }
            trials += 1;
            chunk.flip(&mut file, pair);
            let rows = readable(&file, limits);
            chunk.flip(&mut file, pair);
            if rows > best.0 {
                best = (rows, Some(pair));
            }
        }
        if let Some(pair) = best.1 {
            chunk.flip(&mut file, pair);
        }
    }
    if file == bytes || readable(&file, limits) < readable(bytes, limits) {
        return None;
    }
    Some(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATA: &[u8] = b"IDATa chunk with enough bytes to tell one place from another";

    fn difference(damaged: &[u8]) -> u32 {
        crc32(&[DATA]) ^ crc32(&[damaged])
    }

    #[test]
    fn a_wrong_byte_is_found_by_the_checksum() {
        for at in 0..DATA.len() {
            let mut damaged = DATA.to_vec();
            damaged[at] ^= 0x5A;
            assert_eq!(wrong_byte(DATA.len(), difference(&damaged)), Some((at, 0x5A)));
        }
    }

    #[test]
    fn two_wrong_bits_are_found_by_the_checksum() {
        let mut damaged = DATA.to_vec();
        damaged[7] ^= 0x10;
        damaged[40] ^= 0x01;
        let mut pair = wrong_pairs(DATA.len(), difference(&damaged));
        pair[0].sort_unstable();
        assert_eq!(pair, [[7 * 8 + 4, 40 * 8]]);
        // one of them in the checksum, whose first byte is the high one
        let mut damaged = DATA.to_vec();
        damaged[9] ^= 0x80;
        let mut pair = wrong_pairs(DATA.len(), difference(&damaged) ^ 1 << 31);
        pair[0].sort_unstable();
        assert_eq!(pair, [[9 * 8 + 7, DATA.len() * 8 + 7]]);
    }
}
