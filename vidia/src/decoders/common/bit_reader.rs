//! Reading bits.

/// Reads from the most significant bit on. Behind the end there are zeros, which [`BitReader::is_overread`] tells.
#[derive(Clone)]
pub struct BitReader<'a> {
    data: &'a [u8],
    /// In bits.
    position: usize,
}

impl<'a> BitReader<'a> {
    pub const WINDOW_BITS: u32 = 57;

    #[inline]
    pub const fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }

    #[inline]
    pub const fn position(&self) -> usize {
        self.position
    }

    #[inline]
    pub const fn is_overread(&self) -> bool {
        self.position > self.data.len() * 8
    }

    #[inline]
    pub const fn remaining(&self) -> usize {
        (self.data.len() * 8).saturating_sub(self.position)
    }

    /// The next bits from the highest one of the result on, at least [`Self::WINDOW_BITS`]. The others are zero.
    #[expect(clippy::inline_always, reason = "part of loops that are compiled for AVX2")]
    #[inline(always)]
    pub fn window(&self) -> u64 {
        let start = self.position / 8;
        let bytes = self.data.get(start..).and_then(|rest| rest.first_chunk::<8>()).copied();
        let bytes = bytes.unwrap_or_else(|| {
            let mut bytes = [0; 8];
            let rest = self.data.get(start..).unwrap_or_default();
            bytes.iter_mut().zip(rest).for_each(|(to, &from)| *to = from);
            bytes
        });
        u64::from_be_bytes(bytes) << (self.position % 8)
    }

    /// Whether nothing but zeros follows.
    #[inline]
    pub fn is_rest_zero(&self) -> bool {
        let to_byte = (8 - self.position % 8) as u32;
        let rest = self.data.get(self.position / 8 + 1..).unwrap_or_default();
        self.peek(to_byte) == 0 && rest.iter().all(|&byte| byte == 0)
    }

    /// Up to 32 bits, without moving on.
    #[inline]
    pub fn peek(&self, count: u32) -> u32 {
        (self.window() >> 32 >> (32 - count)) as u32
    }

    #[inline]
    pub const fn skip(&mut self, count: u32) {
        self.position += count as usize;
    }

    #[inline]
    pub fn read(&mut self, count: u32) -> u32 {
        let value = self.peek(count);
        self.skip(count);
        value
    }

    #[inline]
    pub fn flag(&mut self) -> bool {
        self.read(1) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_across_bytes_and_behind_the_end() {
        let mut bits = BitReader::new(&[0b1010_0101, 0xFF, 0x0F]);
        assert_eq!(
            (bits.read(3), bits.read(7), bits.peek(6)),
            (0b101, 0b001_0111, 0b11_1111)
        );
        assert_eq!(bits.read(14), 0b11_1111_0000_1111);
        assert!(!bits.is_overread());
        assert_eq!(bits.read(32), 0);
        assert!(bits.is_overread());
    }

    #[test]
    fn zeros_up_to_the_end() {
        let mut bits = BitReader::new(&[0b1000_0000, 0]);
        assert!(!bits.is_rest_zero());
        bits.skip(1);
        assert!(bits.is_rest_zero());
        bits.skip(20);
        assert!(bits.is_rest_zero());
    }
}
