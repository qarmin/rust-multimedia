//! The short form of Chromaprint: only the bits that change from word to word, as text.

use alloc::{string::String, vec, vec::Vec};

use crate::error::{Error, Result};

/// Number of the algorithm, which Chromaprint calls 2 and counts from 0.
const ALGORITHM: u8 = 1;
const HEADER_BYTES: usize = 4;
/// Distances between bits take three bits, the rest of larger ones five.
const SHORT_BITS: usize = 3;
const LONG_BITS: usize = 5;
const LARGEST_SHORT: u32 = 7;
const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub(super) fn encode(words: &[u32]) -> String {
    let (mut short, mut long) = (Bits::default(), Bits::default());
    let mut before = 0;
    for &word in words {
        let mut changed = word ^ before;
        before = word;
        let mut last = 0;
        while changed != 0 {
            let place = changed.trailing_zeros() + 1;
            changed &= changed - 1;
            let distance = place - last;
            last = place;
            short.push(distance.min(LARGEST_SHORT), SHORT_BITS);
            if distance >= LARGEST_SHORT {
                long.push(distance - LARGEST_SHORT, LONG_BITS);
            }
        }
        short.push(0, SHORT_BITS);
    }
    let [_, count @ ..] = (words.len() as u32).to_be_bytes();
    let mut data = vec![ALGORITHM];
    data.extend(count);
    data.append(&mut short.bytes);
    data.append(&mut long.bytes);
    to_text(&data)
}

pub(super) fn decode(text: &str) -> Result<Vec<u32>> {
    let broken = || Error::damaged("the text is no fingerprint", 0);
    let data = from_text(text).ok_or_else(broken)?;
    let (&[algorithm, count @ ..], body) = data.split_first_chunk::<HEADER_BYTES>().ok_or_else(broken)?;
    if algorithm != ALGORITHM {
        return Err(Error::unsupported("a fingerprint of another algorithm"));
    }
    let [c2, c1, c0] = count;
    let count = u32::from_be_bytes([0, c2, c1, c0]) as usize;
    let mut short = Vec::new();
    let mut ends = 0;
    let mut index = 0;
    while ends < count {
        let value = read(body, index * SHORT_BITS, SHORT_BITS).ok_or_else(broken)?;
        ends += usize::from(value == 0);
        short.push(value);
        index += 1;
    }
    let long = body.get((index * SHORT_BITS).div_ceil(8)..).unwrap_or_default();
    let mut words = Vec::new();
    let (mut word, mut place, mut exceptions) = (0_u32, 0, 0);
    for value in short {
        if value == 0 {
            words.push(word);
            place = 0;
            continue;
        }
        place += value;
        if value == LARGEST_SHORT {
            place += read(long, exceptions * LONG_BITS, LONG_BITS).ok_or_else(broken)?;
            exceptions += 1;
        }
        word ^= 1_u32.checked_shl(place - 1).ok_or_else(broken)?;
    }
    Ok(words)
}

/// Bits from the lowest one of each byte on.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    count: usize,
}

impl Bits {
    fn push(&mut self, value: u32, count: usize) {
        for index in 0..count {
            if self.count.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if let Some(byte) = self.bytes.last_mut() {
                *byte |= ((value >> index & 1) as u8) << (self.count % 8);
            }
            self.count += 1;
        }
    }
}

fn read(data: &[u8], start: usize, count: usize) -> Option<u32> {
    let bit = |index: usize| Some(u32::from(data.get(index / 8)? >> (index % 8) & 1));
    (0..count).try_fold(0, |value, index| Some(value | bit(start + index)? << index))
}

/// Base64 for addresses, without padding.
fn to_text(data: &[u8]) -> String {
    let mut text = String::new();
    for group in data.chunks(3) {
        let bits = (0..3).fold(0, |bits, index| {
            bits << 8 | u32::from(group.get(index).copied().unwrap_or(0))
        });
        text.extend((0..=group.len()).filter_map(|index| {
            let letter = LETTERS.get((bits >> (18 - 6 * index) & 63) as usize)?;
            Some(char::from(*letter))
        }));
    }
    text
}

fn from_text(text: &str) -> Option<Vec<u8>> {
    let mut data = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut count) = (0_u32, 0);
    for letter in text.trim().bytes() {
        let value = LETTERS.iter().position(|&other| other == letter)?;
        bits = bits << 6 | value as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            data.push((bits >> count) as u8);
        }
    }
    Some(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_come_back() {
        for words in [vec![], vec![0], vec![1, 0, u32::MAX, 0x8000_0000, 0x8000_0001, 77, 77]] {
            assert_eq!(decode(&encode(&words)).unwrap(), words);
        }
        for broken in ["", "A", "AQAAAQ", "AgAAAA", "AQ//", "AQD___"] {
            decode(broken).unwrap_err();
        }
    }
}
