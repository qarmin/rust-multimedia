//! Bounds checked big and little endian reads that report the absolute file offset of a failure.

use crate::decoders::common::error::{Error, Result};

#[derive(Debug, Clone, Copy)]
pub struct ByteReader<'a> {
    data: &'a [u8],
    position: usize,
    base: u64,
    what: &'static str,
}

macro_rules! read_int {
    ($($name:ident: $ty:ty = $convert:ident;)*) => {
        $(pub fn $name(&mut self) -> Result<$ty> {
            self.array().map(<$ty>::$convert)
        })*
    };
}

impl<'a> ByteReader<'a> {
    /// `base` is the offset of `data` in the file, `what` names the structure in errors.
    pub const fn new(data: &'a [u8], base: u64, what: &'static str) -> Self {
        Self {
            data,
            position: 0,
            base,
            what,
        }
    }

    pub const fn offset(&self) -> u64 {
        self.base + self.position as u64
    }

    pub const fn remaining(&self) -> usize {
        self.data.len() - self.position
    }

    pub const fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    pub fn bytes(&mut self, count: usize) -> Result<&'a [u8]> {
        let truncated = Error::Truncated {
            what: self.what,
            offset: self.offset(),
        };
        let end = self.position.checked_add(count);
        let slice = end.and_then(|end| self.data.get(self.position..end)).ok_or(truncated)?;
        self.position += count;
        Ok(slice)
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut out = [0; N];
        out.copy_from_slice(self.bytes(N)?);
        Ok(out)
    }

    pub fn skip(&mut self, count: usize) -> Result<()> {
        self.bytes(count).map(drop)
    }

    pub fn rest(&mut self) -> &'a [u8] {
        let slice = self.data.get(self.position..).unwrap_or_default();
        self.position = self.data.len();
        slice
    }

    pub const fn malformed(&self) -> Error {
        Error::Malformed {
            what: self.what,
            offset: self.offset(),
        }
    }

    read_int! {
        u8: u8 = from_be_bytes;
        u16_be: u16 = from_be_bytes;
        u32_be: u32 = from_be_bytes;
        u64_be: u64 = from_be_bytes;
        i32_be: i32 = from_be_bytes;
        i64_be: i64 = from_be_bytes;
        u16_le: u16 = from_le_bytes;
        u32_le: u32 = from_le_bytes;
        u64_le: u64 = from_le_bytes;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_byte_orders_and_reports_the_file_offset() {
        let mut reader = ByteReader::new(&[1, 2, 3, 4, 5], 100, "test");
        assert_eq!(reader.u16_be().unwrap(), 0x0102);
        assert_eq!(reader.u16_le().unwrap(), 0x0403);
        let error = reader.u32_be().unwrap_err();
        assert!(matches!(
            error,
            Error::Truncated {
                what: "test",
                offset: 104
            }
        ));
        assert_eq!(reader.rest(), &[5]);
        assert!(reader.is_empty());
    }

    #[test]
    fn huge_length_is_truncation_not_overflow() {
        let mut reader = ByteReader::new(&[1, 2], 0, "test");
        reader.u8().unwrap();
        reader.bytes(usize::MAX).unwrap_err();
    }
}
