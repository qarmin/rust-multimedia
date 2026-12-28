//! Bounds checked reads of integers that report the file offset of a failure.

use alloc::format;

use crate::{
    error::{Error, Result},
    media::Endian,
};

#[derive(Debug, Clone, Copy)]
pub(crate) struct ByteReader<'a> {
    data: &'a [u8],
    position: usize,
    base: u64,
    endian: Endian,
    what: &'static str,
}

macro_rules! read_int {
    ($($name:ident: $ty:ty;)*) => {
        $(pub(crate) fn $name(&mut self) -> Result<$ty> {
            let bytes = self.array()?;
            Ok(match self.endian {
                Endian::Little => <$ty>::from_le_bytes(bytes),
                Endian::Big => <$ty>::from_be_bytes(bytes),
            })
        })*
    };
}

impl<'a> ByteReader<'a> {
    /// `base` is the offset of `data` in the file, `what` names the structure in errors.
    pub(crate) const fn new(data: &'a [u8], base: u64, endian: Endian, what: &'static str) -> Self {
        Self {
            data,
            position: 0,
            base,
            endian,
            what,
        }
    }

    pub(crate) const fn offset(&self) -> u64 {
        self.base + self.position as u64
    }

    /// Bytes behind the current place.
    #[cfg(any(
        feature = "asf",
        feature = "mp4",
        feature = "caf",
        feature = "matroska",
        feature = "tags"
    ))]
    pub(crate) const fn left(&self) -> usize {
        self.data.len() - self.position
    }

    pub(crate) fn bytes(&mut self, count: usize) -> Result<&'a [u8]> {
        let end = self.position.checked_add(count);
        let slice = end
            .and_then(|end| self.data.get(self.position..end))
            .ok_or_else(|| Error::truncated(format!("{} is too short", self.what), self.offset()))?;
        self.position += count;
        Ok(slice)
    }

    pub(crate) fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut out = [0; N];
        out.copy_from_slice(self.bytes(N)?);
        Ok(out)
    }

    read_int! {
        u16: u16;
        u32: u32;
        u64: u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_byte_orders_and_reports_the_file_offset() {
        let mut little = ByteReader::new(&[1, 2, 3, 4, 5], 100, Endian::Little, "test");
        assert_eq!(little.u16().unwrap(), 0x0201);
        assert_eq!(little.u32().unwrap_err().to_string(), "test is too short at byte 102");
        little.bytes(usize::MAX).unwrap_err();
        assert_eq!(little.bytes(3).unwrap(), &[3, 4, 5]);
        let mut big = ByteReader::new(&[1, 2, 3, 4], 0, Endian::Big, "test");
        assert_eq!(big.u32().unwrap(), 0x0102_0304);
    }
}
