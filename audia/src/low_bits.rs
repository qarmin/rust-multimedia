//! Reading of numbers of any width, the lowest bit first, as the formats of Xiph do.

use alloc::vec::Vec;
const WORD_BYTES: usize = 8;

/// Reads past the end give zeros; [`Self::is_overrun`] tells.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LowBitReader<'a> {
    data: &'a [u8],
    /// In bits, goes on behind the end of `data`.
    position: usize,
}

impl<'a> LowBitReader<'a> {
    /// Most bits that can be read at once.
    pub(crate) const MAX_BITS: u32 = 32;
    /// Bits that [`Self::peek_far`] always has.
    #[cfg(any(feature = "vorbis", feature = "ogg"))]
    pub(crate) const FAR_BITS: u32 = 57;

    pub(crate) const fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }

    /// The next 32 bits without reading them, the first one lowest.
    #[inline(always)]
    pub(crate) fn peek(&self) -> u32 {
        self.peek_far() as u32
    }

    /// The next [`Self::FAR_BITS`] bits without reading them, the first one lowest.
    #[inline(always)]
    pub(crate) fn peek_far(&self) -> u64 {
        let rest = self.data.get(self.position / 8..).unwrap_or_default();
        let word = match rest.first_chunk::<WORD_BYTES>() {
            Some(bytes) => u64::from_le_bytes(*bytes),
            None => last_word(rest),
        };
        word >> (self.position % 8)
    }

    #[inline(always)]
    pub(crate) const fn skip(&mut self, count: u32) {
        self.position += count as usize;
    }

    /// The next `count` bits, at most [`Self::MAX_BITS`].
    #[inline(always)]
    pub(crate) fn bits(&mut self, count: u32) -> u32 {
        debug_assert!(count <= Self::MAX_BITS);
        let mask = (1_u64 << count) - 1;
        let value = u64::from(self.peek()) & mask;
        self.skip(count);
        value as u32
    }

    #[inline(always)]
    pub(crate) fn bit(&mut self) -> bool {
        self.bits(1) == 1
    }

    /// Where the next bit is.
    #[cfg(any(
        feature = "nellymoser",
        all(feature = "repair", any(feature = "ogg", feature = "wavpack"))
    ))]
    pub(crate) const fn position(&self) -> usize {
        self.position
    }

    /// Whether more was read than there is.
    #[inline(always)]
    pub(crate) const fn is_overrun(&self) -> bool {
        self.position > self.data.len() * 8
    }

    /// Bits that are left.
    pub(crate) const fn left(&self) -> usize {
        (self.data.len() * 8).saturating_sub(self.position)
    }
}

#[cfg(all(feature = "repair", feature = "wavpack"))]
#[derive(Debug, Default)]
pub(crate) struct LowBitWriter {
    words: Vec<u8>,
    pending: u64,
    count: u32,
}

#[cfg(all(feature = "repair", feature = "wavpack"))]
impl LowBitWriter {
    /// Appends the lowest `count` bits of a value, at most 32.
    pub(crate) fn push(&mut self, value: u32, count: u32) {
        self.pending |= u64::from(value) << self.count;
        self.count += count;
        while self.count >= u8::BITS {
            self.words.push(self.pending as u8);
            self.pending >>= u8::BITS;
            self.count -= u8::BITS;
        }
    }

    /// The bytes, filled up with ones to a whole number of 16 bits.
    pub(crate) fn into_words(mut self) -> Vec<u8> {
        self.push(u32::from(u8::MAX) >> self.count, u8::BITS - self.count);
        if self.words.len() % 2 == 1 {
            self.words.push(u8::MAX);
        }
        self.words
    }
}

#[cold]
fn last_word(rest: &[u8]) -> u64 {
    let bytes = rest.iter().take(WORD_BYTES).enumerate();
    bytes.fold(0, |word, (index, &byte)| word | u64::from(byte) << (8 * index))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_numbers_across_bytes() {
        let mut reader = LowBitReader::new(&[0b1010_0110, 0b0000_1101, 0xff, 1, 2, 3, 4, 5, 6]);
        assert_eq!((reader.bits(3), reader.bit()), (0b110, false));
        assert_eq!(reader.bits(8), 0b1101_1010);
        assert_eq!((reader.bits(0), reader.bits(32)), (0, 0x3020_1ff0));
        assert!(!reader.is_overrun());
        assert_eq!(reader.left(), 28);
        assert_eq!(reader.bits(32), 0x0060_5040);
        assert!(reader.is_overrun());
    }
}
