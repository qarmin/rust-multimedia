//! Reading of numbers of any width, the highest bit first.

use alloc::vec::Vec;
const WORD_BYTES: usize = 8;
const WORD_BITS: u32 = 64;

/// Reads past the end give zeros; [`Self::is_overrun`] tells, so that inner loops need no error handling.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BitReader<'a> {
    data: &'a [u8],
    /// Next byte to load; goes on behind the end of `data`.
    next: usize,
    /// Loaded bits, the first one on top. Below the first `count` bits there may be more correct ones.
    word: u64,
    count: u32,
}

impl<'a> BitReader<'a> {
    /// Most bits that [`Self::bits`] can read at once.
    pub(crate) const MAX_BITS: u32 = 56;

    pub(crate) const fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            next: 0,
            word: 0,
            count: 0,
        }
    }

    /// Loads at least [`Self::MAX_BITS`]. Only needed before [`Self::peek`] and [`Self::skip`].
    #[inline(always)]
    pub(crate) fn refill(&mut self) {
        if let Some(bytes) = self.data.get(self.next..).and_then(|rest| rest.first_chunk()) {
            self.word |= u64::from_be_bytes(*bytes) >> self.count;
            self.next += ((WORD_BITS - 1 - self.count) / 8) as usize;
            self.count |= Self::MAX_BITS;
        } else {
            // By value, so that the reader can stay in registers.
            *self = self.refilled_at_end();
        }
    }

    #[cold]
    #[inline(never)]
    fn refilled_at_end(mut self) -> Self {
        // Bits below `count` may be there already, loading them again changes nothing.
        while self.count <= WORD_BITS - 8 {
            let byte = self.data.get(self.next).copied().unwrap_or(0);
            self.word |= u64::from(byte) << (WORD_BITS - 8 - self.count);
            self.next += 1;
            self.count += 8;
        }
        self
    }

    #[inline(always)]
    fn consume(&mut self, bits: u32) {
        self.word <<= bits;
        self.count -= bits;
    }

    /// The next `count` bits without reading them, of those that [`Self::refill`] has loaded; at least one.
    #[cfg(any(
        feature = "aac",
        feature = "alac",
        feature = "mp3",
        feature = "musepack",
        feature = "truehd"
    ))]
    #[inline(always)]
    pub(crate) const fn peek(&self, count: u32) -> u64 {
        debug_assert!(count > 0 && count <= self.count);
        self.word >> (WORD_BITS - count)
    }

    /// Skips bits that [`Self::refill`] has loaded.
    #[cfg(any(
        feature = "aac",
        feature = "alac",
        feature = "mp3",
        feature = "musepack",
        feature = "truehd"
    ))]
    #[inline(always)]
    pub(crate) fn skip(&mut self, count: u32) {
        debug_assert!(count <= self.count);
        self.consume(count);
    }

    /// The next `count` bits, at most [`Self::MAX_BITS`].
    #[inline(always)]
    pub(crate) fn bits(&mut self, count: u32) -> u64 {
        debug_assert!(count <= Self::MAX_BITS);
        self.refill();
        // Two shifts, because one by 64 is not allowed.
        let value = (self.word >> 1) >> (WORD_BITS - 1 - count);
        self.consume(count);
        value
    }

    #[inline(always)]
    pub(crate) fn bit(&mut self) -> bool {
        self.bits(1) == 1
    }

    /// A number in two's complement.
    #[inline(always)]
    pub(crate) fn signed_bits(&mut self, count: u32) -> i64 {
        if count == 0 {
            return 0;
        }
        let shift = WORD_BITS - count;
        (self.bits(count) << shift).cast_signed() >> shift
    }

    /// Counts zeros up to the next one, which is skipped too.
    #[inline]
    pub(crate) fn unary(&mut self) -> u32 {
        let mut zeros = 0;
        loop {
            self.refill();
            let found = self.word.leading_zeros();
            if found < self.count {
                // Two steps, because both together may be all 64 bits.
                self.consume(found);
                self.consume(1);
                return zeros + found;
            }
            zeros += self.count;
            self.word = 0;
            self.count = 0;
            if self.next > self.data.len() {
                return zeros;
            }
        }
    }

    /// A number of the Rice code: the high part in unary, `low_bits` (at most 32) as they are.
    #[inline(always)]
    pub(crate) fn rice(&mut self, low_bits: u32) -> u64 {
        self.refill();
        let high = self.word.leading_zeros();
        let len = high + 1 + low_bits;
        if len <= Self::MAX_BITS {
            let low = ((self.word << high << 1) >> 1) >> (WORD_BITS - 1 - low_bits);
            self.consume(len);
            return u64::from(high) << low_bits | low;
        }
        self.long_rice(low_bits)
    }

    /// Two numbers of the Rice code, which mostly need to be loaded only once.
    #[cfg(any(feature = "flac", feature = "ogg"))]
    #[inline(always)]
    pub(crate) fn two_rice(&mut self, low_bits: u32) -> [u64; 2] {
        self.refill();
        let start = self.word;
        let first_high = start.leading_zeros();
        // Both codes only count when they are short enough, so the shifts may wrap for others.
        let first_len = first_high + 1 + low_bits;
        let rest = start.wrapping_shl(first_len);
        let second_high = rest.leading_zeros();
        let second_len = second_high + 1 + low_bits;
        if first_len + second_len > Self::MAX_BITS {
            return [self.rice(low_bits), self.rice(low_bits)];
        }
        self.word = rest << second_len;
        self.count -= first_len + second_len;
        let low = |word: u64, high: u32| ((word << high << 1) >> 1) >> (WORD_BITS - 1 - low_bits);
        [
            u64::from(first_high) << low_bits | low(start, first_high),
            u64::from(second_high) << low_bits | low(rest, second_high),
        ]
    }

    #[cold]
    fn long_rice(&mut self, low_bits: u32) -> u64 {
        u64::from(self.unary()) << low_bits | self.bits(low_bits)
    }

    /// Skips any number of bits.
    #[cfg(any(
        feature = "aac",
        feature = "ac3",
        feature = "alac",
        feature = "ogg",
        feature = "speex"
    ))]
    pub(crate) fn skip_far(&mut self, count: usize) {
        let position = self.position().saturating_add(count);
        self.next = position / 8;
        self.word = 0;
        self.count = 0;
        self.bits((position % 8) as u32);
    }

    /// Bits read so far, also those behind the end.
    pub(crate) const fn position(&self) -> usize {
        self.next * 8 - self.count as usize
    }

    /// Skips to the next whole byte and returns its position.
    pub(crate) fn align(&mut self) -> usize {
        let bits = self.count % 8;
        self.consume(bits);
        self.position() / 8
    }

    /// Whether more was read than there is.
    pub(crate) const fn is_overrun(&self) -> bool {
        self.position() > self.data.len() * WORD_BYTES
    }
}

/// Collects numbers of a few bits, the highest one first.
#[cfg(all(
    feature = "repair",
    any(
        feature = "aac",
        feature = "ac3",
        feature = "alac",
        feature = "musepack",
        feature = "sbc",
        feature = "truehd"
    )
))]
#[derive(Debug, Default)]
pub(crate) struct BitWriter {
    pub(crate) bytes: Vec<u8>,
    /// Bits so far.
    pub(crate) count: usize,
}

#[cfg(all(
    feature = "repair",
    any(
        feature = "aac",
        feature = "ac3",
        feature = "alac",
        feature = "musepack",
        feature = "sbc",
        feature = "truehd"
    )
))]
impl BitWriter {
    pub(crate) fn push(&mut self, value: u32, count: u32) {
        for shift in (0..count).rev() {
            if self.count.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if let Some(last) = self.bytes.last_mut() {
                *last |= ((value >> shift & 1) as u8) << (7 - self.count % 8);
            }
            self.count += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unary_may_take_a_whole_word() {
        // Only the last bytes are loaded one by one, up to 64 bits.
        let mut data = [0; 14];
        data[13] = 1;
        let mut reader = BitReader::new(&data);
        reader.bits(48);
        assert_eq!(reader.unary(), 63);
        assert_eq!(reader.position(), 14 * 8);
    }

    #[test]
    fn reads_across_words_like_a_string_of_bits() {
        let data: Vec<u8> = (0..60_u32).map(|index| (index * 151 + 7) as u8).collect();
        let all: Vec<u64> = data
            .iter()
            .flat_map(|byte| (0..8).rev().map(move |bit| u64::from(byte >> bit & 1)))
            .collect();
        let mut reader = BitReader::new(&data);
        let mut position = 0;
        for count in (0..=56).chain([1, 1, 3]).cycle() {
            let end = position + count as usize;
            let Some(expected) = all.get(position..end) else {
                break;
            };
            let expected = expected.iter().fold(0, |value, bit| value << 1 | bit);
            assert_eq!(reader.bits(count), expected, "{count} bits at {position}");
            position = end;
            assert_eq!(reader.position(), position);
        }
        assert!(!reader.is_overrun());
    }

    #[test]
    fn signed_unary_and_rice() {
        let mut reader = BitReader::new(&[0b1110_0101, 0b1000_0000, 0, 0, 0, 0, 0, 0, 0, 0, 0b0101_1010]);
        assert_eq!(reader.signed_bits(3), -1);
        assert_eq!(reader.unary(), 2);
        assert_eq!(reader.rice(1), 1 << 1 | 1);
        let mut again = reader;
        assert_eq!(reader.unary(), 72);
        assert_eq!(again.rice(3), 72 << 3 | 0b011);
        assert_eq!(again.align(), 11);
        assert!(!again.is_overrun());
        again.unary();
        assert!(again.is_overrun());
    }

    #[cfg(any(feature = "flac", feature = "ogg"))]
    #[test]
    fn two_rice_codes_are_the_same_as_one_and_one() {
        let mut state = 1_u32;
        // Many zeros, so that there are long codes as well.
        let data: Vec<u8> = std::iter::repeat_with(|| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            if state >> 30 == 0 { (state >> 16) as u8 } else { 0 }
        })
        .take(4000)
        .collect();
        for low_bits in 0..=30 {
            let (mut one, mut two) = (BitReader::new(&data), BitReader::new(&data));
            while !one.is_overrun() {
                assert_eq!(two.two_rice(low_bits), [one.rice(low_bits), one.rice(low_bits)]);
                assert_eq!(two.position(), one.position());
            }
        }
    }

    #[test]
    fn the_end_gives_zeros() {
        let mut reader = BitReader::new(&[0xff]);
        assert_eq!(reader.bits(8), 0xff);
        assert!(!reader.is_overrun());
        assert_eq!(reader.bits(1), 0);
        assert!(reader.is_overrun());
        let mut empty = BitReader::new(&[]);
        empty.rice(32);
        assert!(empty.is_overrun());
    }
}
