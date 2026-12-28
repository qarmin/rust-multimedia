//! Unpacks data compressed with zlib (RFC 1950 and RFC 1951).

use alloc::vec::Vec;

use crate::{
    control::Cancel,
    error::{Error, Result},
};

const MAX_CODE_BITS: usize = 15;
/// Codes up to this length are found with one look.
const QUICK_BITS: u32 = 9;
const LENGTH_BITS: u32 = 4;
const CHECKSUM_BYTES: usize = 4;
const HEADER_BYTES: usize = 2;
/// Method 8 (deflate) with the largest window.
#[cfg(any(feature = "repair", test))]
const STORED_HEADER: [u8; HEADER_BYTES] = [0x78, 0x01];

const END_OF_BLOCK: u16 = 256;
const FIRST_LENGTH: u16 = 257;
const LENGTHS: [(u16, u32); 29] = [
    (3, 0),
    (4, 0),
    (5, 0),
    (6, 0),
    (7, 0),
    (8, 0),
    (9, 0),
    (10, 0),
    (11, 1),
    (13, 1),
    (15, 1),
    (17, 1),
    (19, 2),
    (23, 2),
    (27, 2),
    (31, 2),
    (35, 3),
    (43, 3),
    (51, 3),
    (59, 3),
    (67, 4),
    (83, 4),
    (99, 4),
    (115, 4),
    (131, 5),
    (163, 5),
    (195, 5),
    (227, 5),
    (258, 0),
];
const MAX_DISTANCES: u16 = 30;

/// Bits from the lowest one of every byte on.
struct Bits<'a> {
    data: &'a [u8],
    position: usize,
    buffer: u64,
    count: u32,
}

impl Bits<'_> {
    fn refill(&mut self) {
        while self.count <= u64::BITS - u8::BITS
            && let Some(&byte) = self.data.get(self.position)
        {
            self.buffer |= u64::from(byte) << self.count;
            self.position += 1;
            self.count += u8::BITS;
        }
    }

    const fn skip(&mut self, count: u32) -> Option<()> {
        if count > self.count {
            return None;
        }
        self.buffer >>= count;
        self.count -= count;
        Some(())
    }

    /// At most 16 bits.
    fn take(&mut self, count: u32) -> Option<u16> {
        if self.count < count {
            self.refill();
        }
        let value = self.buffer & ((1 << count) - 1);
        self.skip(count)?;
        Some(value as u16)
    }

    /// Goes to the next whole byte and gives back what was read ahead.
    fn align(&mut self) {
        self.position -= (self.count / u8::BITS) as usize;
        (self.buffer, self.count) = (0, 0);
    }

    fn bytes(&mut self, len: usize) -> Option<&[u8]> {
        let bytes = self.data.get(self.position..)?.get(..len)?;
        self.position += len;
        Some(bytes)
    }
}

/// A canonical Huffman code.
struct Codes {
    /// Symbol and length of the code, by the next bits; 0 for longer codes.
    quick: [u16; 1 << QUICK_BITS],
    /// Number of codes of every length.
    counts: [u16; MAX_CODE_BITS + 1],
    /// In the order of their codes.
    symbols: Vec<u16>,
}

impl Codes {
    /// `None` when there are more codes than bits can tell apart.
    fn new(lengths: &[u8]) -> Option<Self> {
        let mut counts = [0_u16; MAX_CODE_BITS + 1];
        for &len in lengths {
            *counts.get_mut(usize::from(len))? += 1;
        }
        counts[0] = 0;
        let mut codes = [0_u16; MAX_CODE_BITS + 1];
        let mut left = 1_i32;
        let mut code = 0_u16;
        for (first, &count) in codes.iter_mut().zip(&counts).skip(1) {
            left = left * 2 - i32::from(count);
            if left < 0 {
                return None;
            }
            *first = code;
            code = code.wrapping_add(count).wrapping_mul(2);
        }
        let mut quick = [0; 1 << QUICK_BITS];
        let mut ordered = Vec::with_capacity(lengths.len());
        for (symbol, &len) in lengths.iter().enumerate() {
            if len == 0 {
                continue;
            }
            ordered.push((len, symbol as u16));
            let len_bits = u32::from(len);
            let first = codes.get_mut(usize::from(len))?;
            let code = *first;
            *first = first.wrapping_add(1);
            if len_bits <= QUICK_BITS {
                let start = usize::from(code.reverse_bits() >> (u16::BITS - len_bits));
                let entry = (symbol as u16) << LENGTH_BITS | u16::from(len);
                for place in quick.iter_mut().skip(start).step_by(1 << len_bits) {
                    *place = entry;
                }
            }
        }
        ordered.sort_unstable();
        Some(Self {
            quick,
            counts,
            symbols: ordered.into_iter().map(|(_, symbol)| symbol).collect(),
        })
    }

    fn read(&self, bits: &mut Bits<'_>) -> Option<u16> {
        if bits.count < MAX_CODE_BITS as u32 {
            bits.refill();
        }
        let mask = (1 << QUICK_BITS) - 1;
        let entry = *self.quick.get((bits.buffer & mask) as usize)?;
        if entry != 0 {
            bits.skip(u32::from(entry) & ((1 << LENGTH_BITS) - 1))?;
            return Some(entry >> LENGTH_BITS);
        }
        let mut ahead = bits.buffer;
        let (mut code, mut first, mut index) = (0_usize, 0_usize, 0_usize);
        for (len, &count) in (1..).zip(self.counts.iter().skip(1)) {
            code |= (ahead & 1) as usize;
            ahead >>= 1;
            let count = usize::from(count);
            if code < first + count {
                bits.skip(len)?;
                return self.symbols.get(index + code.checked_sub(first)?).copied();
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        None
    }
}

/// The codes that a block uses when it brings none.
fn fixed_codes() -> Option<(Codes, Codes)> {
    let mut lengths = [8; 288];
    for (symbol, len) in lengths.iter_mut().enumerate() {
        *len = match symbol {
            0..=143 | 280.. => 8,
            144..=255 => 9,
            256..=279 => 7,
        };
    }
    Some((Codes::new(&lengths)?, Codes::new(&[5; MAX_DISTANCES as usize])?))
}

fn read_codes(bits: &mut Bits<'_>) -> Option<(Codes, Codes)> {
    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
    let literals = usize::from(bits.take(5)?) + 257;
    let distances = usize::from(bits.take(5)?) + 1;
    let count = usize::from(bits.take(4)?) + 4;
    let mut lengths = [0; ORDER.len()];
    for &place in ORDER.iter().take(count) {
        *lengths.get_mut(place)? = bits.take(3)? as u8;
    }
    let codes = Codes::new(&lengths)?;
    let all = literals + distances;
    let mut lengths: Vec<u8> = Vec::with_capacity(all);
    while lengths.len() < all {
        let (len, times) = match codes.read(bits)? {
            16 => (*lengths.last()?, bits.take(2)? + 3),
            17 => (0, bits.take(3)? + 3),
            18 => (0, bits.take(7)? + 11),
            len => (len as u8, 1),
        };
        lengths.resize(lengths.len() + usize::from(times), len);
    }
    if lengths.len() > all {
        return None;
    }
    let (literals, distances) = lengths.split_at(literals);
    Some((Codes::new(literals)?, Codes::new(distances)?))
}

/// Length and distance of bytes that were there before; `symbol` tells the length.
fn read_copy(bits: &mut Bits<'_>, symbol: u16, distances: &Codes) -> Option<(usize, usize)> {
    let &(len, extra) = LENGTHS.get(usize::from(symbol.checked_sub(FIRST_LENGTH)?))?;
    let len = usize::from(len + bits.take(extra)?);
    let symbol = distances.read(bits).filter(|&symbol| symbol < MAX_DISTANCES)?;
    // Every pair of symbols takes one bit more than the one before.
    let extra = (u32::from(symbol) / 2).saturating_sub(1);
    let base = if symbol < 4 {
        usize::from(symbol)
    } else {
        usize::from(2 + (symbol & 1)) << extra
    };
    Some((len, base + usize::from(bits.take(extra)?) + 1))
}

fn too_long(limit: usize) -> Error {
    Error::limit("the length of unpacked data", limit)
}

/// Appends the bytes of a block. The outer error is that of a stop or a limit, `None` tells damage.
fn read_block(
    bits: &mut Bits<'_>,
    (literals, distances): &(Codes, Codes),
    out: &mut Vec<u8>,
    limit: usize,
    cancel: &Cancel,
) -> Result<Option<()>> {
    for step in 1.. {
        cancel.check_step(step)?;
        let Some(symbol) = literals.read(bits) else {
            return Ok(None);
        };
        if symbol == END_OF_BLOCK {
            break;
        }
        if out.len() >= limit {
            return Err(too_long(limit));
        }
        if symbol < END_OF_BLOCK {
            out.push(symbol as u8);
            continue;
        }
        let Some((len, distance)) = read_copy(bits, symbol, distances) else {
            return Ok(None);
        };
        let Some(start) = out.len().checked_sub(distance) else {
            return Ok(None);
        };
        if out.len() + len > limit {
            return Err(too_long(limit));
        }
        // What was just copied may be copied again.
        let mut left = len;
        while left > 0 {
            let count = left.min(out.len() - start);
            out.extend_from_within(start..start + count);
            left -= count;
        }
    }
    Ok(Some(()))
}

fn read_stored(bits: &mut Bits<'_>, out: &mut Vec<u8>, limit: usize) -> Result<Option<()>> {
    bits.align();
    let lengths = bits.bytes(4).and_then(|bytes| bytes.first_chunk::<4>()).copied();
    let Some([low, high, low_again, high_again]) = lengths else {
        return Ok(None);
    };
    let len = u16::from_le_bytes([low, high]);
    if len != !u16::from_le_bytes([low_again, high_again]) {
        return Ok(None);
    }
    let Some(bytes) = bits.bytes(usize::from(len)) else {
        return Ok(None);
    };
    if out.len() + bytes.len() > limit {
        return Err(too_long(limit));
    }
    out.extend_from_slice(bytes);
    Ok(Some(()))
}

fn checksum(data: &[u8]) -> u32 {
    const MODULUS: u32 = 65521;
    /// So many bytes fit into 32 bits without a division.
    const PIECE_BYTES: usize = 5552;
    let (mut low, mut high) = (1, 0);
    for piece in data.chunks(PIECE_BYTES) {
        for &byte in piece {
            low += u32::from(byte);
            high += low;
        }
        low %= MODULUS;
        high %= MODULUS;
    }
    high << 16 | low
}

fn has_header(data: &[u8]) -> bool {
    const DEFLATE: u8 = 8;
    const HAS_DICTIONARY: u8 = 0x20;
    data.first_chunk::<HEADER_BYTES>().is_some_and(|header| {
        header[0] & 0xf == DEFLATE && header[1] & HAS_DICTIONARY == 0 && u16::from_be_bytes(*header).is_multiple_of(31)
    })
}

/// Unpacks a stream of zlib and compares its checksum. Bytes behind it are ignored. Places of errors count from the start of `data`.
pub(crate) fn unpack(data: &[u8], limit: usize, cancel: &Cancel) -> Result<Vec<u8>> {
    let damaged = |bits: &Bits<'_>| Error::damaged("compressed data is damaged", bits.position as u64);
    let mut bits = Bits {
        data,
        position: 0,
        buffer: 0,
        count: 0,
    };
    if !has_header(data) {
        return Err(damaged(&bits));
    }
    bits.position = HEADER_BYTES;
    let mut out = Vec::new();
    for step in 1_usize.. {
        // Blocks may be empty.
        cancel.check_step(step)?;
        let Some((is_last, kind)) = bits.take(1).zip(bits.take(2)) else {
            return Err(damaged(&bits));
        };
        let read = match kind {
            0 => read_stored(&mut bits, &mut out, limit)?,
            1 | 2 => {
                let codes = if kind == 1 {
                    fixed_codes()
                } else {
                    read_codes(&mut bits)
                };
                match codes {
                    Some(codes) => read_block(&mut bits, &codes, &mut out, limit, cancel)?,
                    None => None,
                }
            }
            _ => None,
        };
        if read.is_none() {
            return Err(damaged(&bits));
        }
        if is_last == 1 {
            break;
        }
    }
    bits.align();
    let told = bits.bytes(CHECKSUM_BYTES).and_then(|bytes| bytes.first_chunk());
    if told.map(|&told| u32::from_be_bytes(told)) != Some(checksum(&out)) {
        return Err(damaged(&bits));
    }
    Ok(out)
}

/// A stream of zlib that holds the data as it is.
#[cfg(any(feature = "repair", test))]
pub(crate) fn pack(data: &[u8]) -> Vec<u8> {
    const BLOCK_HEADER_BYTES: usize = 5;
    const MAX_BLOCK_BYTES: usize = u16::MAX as usize;
    let count = data.len().div_ceil(MAX_BLOCK_BYTES).max(1);
    let mut out = Vec::with_capacity(HEADER_BYTES + count * BLOCK_HEADER_BYTES + data.len() + CHECKSUM_BYTES);
    out.extend(STORED_HEADER);
    for index in 0..count {
        let rest = data.get(index * MAX_BLOCK_BYTES..).unwrap_or_default();
        let piece = rest.get(..MAX_BLOCK_BYTES).unwrap_or(rest);
        let len = piece.len() as u16;
        out.push(u8::from(index + 1 == count));
        out.extend(len.to_le_bytes());
        out.extend((!len).to_le_bytes());
        out.extend_from_slice(piece);
    }
    out.extend(checksum(data).to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use alloc::format;

    use super::*;

    const LIMIT: usize = 1 << 20;

    fn unpacked(data: &[u8]) -> Option<Vec<u8>> {
        unpack(data, LIMIT, &Cancel::default()).ok()
    }

    #[test]
    fn blocks_of_every_kind() {
        // Written by zlib.
        const FIXED: &[u8] = b"\x78\x01\x4b\xcc\x49\xc9\xcc\x57\x48\x24\x9a\x04\x00\xac\x7f\x11\x49";
        const OWN_CODES: &[u8] = b"\x78\xda\x15\x8f\xc9\x0d\x00\x31\x08\x03\x2b\xb2\xc4\x15\x12\x44\xff\x7d\xed\xec\x2b\xb2\xf0\x31\x31\xd9\xba\x7c\x43\xb5\xa9\xd9\x92\xf7\x1e\xc5\xd9\x56\xf6\x5e\xd5\xec\x53\xd7\x8e\x9e\xaf\x9b\xdc\x08\x90\x08\x54\xc8\xab\xd6\x93\xcc\xac\x13\x9d\x5e\x27\x4c\xda\x9b\x0e\xd4\x55\x3c\x6e\x4f\x19\x38\x87\x4e\xb6\x4c\x45\x4b\xb8\xaa\x50\x4c\xbf\xda\x48\x9d\x98\x8d\xd2\xb9\xbd\x71\xd4\xb4\x44\xab\x7f\x75\x75\xff\xdb\xd3\xfd\x9d\xa0\x90\x4b\xd3\xd0\x92\xae\xa1\x33\x61\x31\x26\x12\x18\x63\x31\xa1\x71\x00\xf2\x80\x4a\x53\x36\x2f\x78\x79\xe5\x09\x6d\xbe\x9f\x1d\xff\xc8\x0f\x7f\xf9\x00\x9f\xbb\x35\x75";
        assert_eq!(unpacked(FIXED).unwrap(), b"aldio aldio ".repeat(4));
        let text = (0..40)
            .map(|number| format!("{number}-{};", number * number))
            .collect::<Vec<_>>()
            .concat();
        assert_eq!(unpacked(OWN_CODES).unwrap(), text.as_bytes());
        for len in [0, 1, 65535, 65536, 200_000] {
            let data: Vec<u8> = (0..len).map(|index: u32| ((index * 7) >> 3) as u8).collect();
            assert_eq!(unpacked(&pack(&data)).unwrap(), data);
        }
        for data in [FIXED, OWN_CODES] {
            for len in 0..data.len() {
                assert_eq!(unpacked(&data[..len]), None, "{len}");
            }
            let mut wrong = data.to_vec();
            for place in 0..data.len() * 8 {
                wrong[place / 8] ^= 1 << (place % 8);
                drop(unpacked(&wrong));
                wrong[place / 8] ^= 1 << (place % 8);
            }
            let error = unpack(data, 10, &Cancel::default()).unwrap_err();
            assert!(!error.is_damage(), "{error}");
        }
    }

    #[test]
    fn codes_that_are_too_long_for_the_table() {
        let lengths: Vec<u8> = (1..=15).chain([15]).collect();
        let codes = Codes::new(&lengths).unwrap();
        let mut bits = Bits {
            // 12 ones and a zero, then 15 ones.
            data: &[0xff, 0xef, 0xff, 0x0f],
            position: 0,
            buffer: 0,
            count: 0,
        };
        assert_eq!(codes.read(&mut bits), Some(12));
        assert_eq!(codes.read(&mut bits), Some(15));
        assert!(Codes::new(&[1, 1, 1]).is_none());
    }
}
