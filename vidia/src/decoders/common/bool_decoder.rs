//! The boolean entropy decoder that VP8 (RFC 6386, section 7) and VP9 (bitstream specification, section 9.2) share.

pub(super) const EVEN: u8 = 128;
/// Bits that take part in a decision, the others are read ahead.
const WINDOW: u32 = 8;
const VALUE_BYTES: usize = size_of::<u64>();

/// Where a reader takes the decisions of an encoder from.
pub trait Decisions {
    fn bool(&mut self, probability: u8) -> bool;

    #[inline]
    fn flag(&mut self) -> bool {
        self.bool(EVEN)
    }

    #[inline]
    fn literal(&mut self, bits: u32) -> u32 {
        (0..bits).fold(0, |value, _| value << 1 | u32::from(self.flag()))
    }
}

impl Decisions for BoolDecoder<'_> {
    #[inline]
    fn bool(&mut self, probability: u8) -> bool {
        self.bool(probability)
    }
}

#[derive(Clone)]
pub struct BoolDecoder<'a> {
    data: &'a [u8],
    /// Next byte to load, which runs on behind the end.
    position: usize,
    /// The top byte is compared with the split, the bytes below it are read ahead.
    value: u64,
    /// Bits read ahead.
    available: i32,
    range: u32,
}

impl<'a> BoolDecoder<'a> {
    #[inline]
    pub fn new(data: &'a [u8]) -> Self {
        let mut decoder = Self {
            data,
            position: 0,
            value: 0,
            available: -(WINDOW as i32),
            range: 255,
        };
        decoder.refill();
        decoder
    }

    /// Behind the end there are zeros. The part of the last byte that does not fit is loaded again next time.
    #[inline]
    fn refill(&mut self) {
        let used = (self.available + WINDOW as i32) as u32;
        let rest = self.data.get(self.position..).unwrap_or_default();
        let bytes = rest.first_chunk::<VALUE_BYTES>().copied().unwrap_or_else(|| {
            let mut bytes = [0; VALUE_BYTES];
            bytes.iter_mut().zip(rest).for_each(|(to, &from)| *to = from);
            bytes
        });
        let loaded = (u64::BITS - used) / u8::BITS;
        self.value |= u64::from_be_bytes(bytes) >> used;
        self.position += loaded as usize;
        self.available += (loaded * u8::BITS) as i32;
    }

    #[inline]
    pub fn bool(&mut self, probability: u8) -> bool {
        let split = 1 + (((self.range - 1) * u32::from(probability)) >> 8);
        let threshold = u64::from(split) << (u64::BITS - WINDOW);
        let bit = self.value >= threshold;
        if bit {
            self.range -= split;
            self.value -= threshold;
        } else {
            self.range = split;
        }
        let shift = self.range.leading_zeros() - (u32::BITS - WINDOW);
        self.range <<= shift;
        self.value <<= shift;
        self.available -= shift as i32;
        if self.available < 0 {
            self.refill();
        }
        bit
    }

    #[inline]
    pub fn flag(&mut self) -> bool {
        self.bool(EVEN)
    }

    #[inline]
    pub fn literal(&mut self, bits: u32) -> u32 {
        (0..bits).fold(0, |value, _| value << 1 | u32::from(self.flag()))
    }

    #[inline]
    pub const fn data(&self) -> &[u8] {
        self.data
    }

    /// Bytes that took part in a decision, which may be more than there are.
    #[inline]
    pub const fn consumed_bytes(&self) -> usize {
        self.position - (if self.available > 0 { self.available } else { 0 } / 8) as usize
    }

    /// Whether the data had enough bits and what is left of it is padding with zeros.
    #[inline]
    pub fn is_at_end(&self) -> bool {
        let rest = self.data.get(self.position..).unwrap_or_default();
        let consumed_bits = self.position as i64 * 8 - i64::from(self.available);
        consumed_bits <= self.data.len() as i64 * 8 && self.value << WINDOW == 0 && rest.iter().all(|&byte| byte == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_are_read_past_the_end_as_zeros() {
        let mut bits = BoolDecoder::new(&[0; 3]);
        assert_eq!(bits.literal(64), 0);
    }

    #[test]
    fn end_is_only_reached_with_zeros_behind() {
        let read = |data: &[u8]| {
            let mut bits = BoolDecoder::new(data);
            bits.literal(4);
            bits.is_at_end()
        };
        assert!(read(&[0x12, 0x00, 0x00]));
        assert!(!read(&[0x12, 0x00, 0x01]));
        assert!(!read(&[0; 20].map(|_| 0xff)));
        let mut short = BoolDecoder::new(&[0]);
        short.literal(16);
        assert!(!short.is_at_end());
    }
}
