//! Writes the fields of parameter sets.

#[derive(Default)]
pub(crate) struct BitWriter {
    bytes: Vec<u8>,
    /// Bits of the last byte that are still free.
    free: u32,
}

impl BitWriter {
    fn push(&mut self, bit: bool) {
        if self.free == 0 {
            self.bytes.push(0);
            self.free = u8::BITS;
        }
        self.free -= 1;
        if let Some(last) = self.bytes.last_mut() {
            *last |= u8::from(bit) << self.free;
        }
    }

    /// `u(n)`
    pub(crate) fn u(&mut self, count: u32, value: u32) -> &mut Self {
        for bit in (0..count).rev() {
            self.push(value.checked_shr(bit).unwrap_or(0) & 1 != 0);
        }
        self
    }

    /// `ue(v)`, for numbers below the largest one.
    pub(crate) fn ue(&mut self, value: u32) -> &mut Self {
        let code = value + 1;
        let zeros = code.ilog2();
        self.u(zeros, 0).u(zeros + 1, code)
    }

    /// `se(v)`
    pub(crate) fn se(&mut self, value: i32) -> &mut Self {
        let twice = 2 * value.unsigned_abs();
        self.ue(if value > 0 { twice - 1 } else { twice })
    }

    /// Fills the last byte with ones or zeros.
    pub(crate) fn align(&mut self, bit: bool) -> &mut Self {
        while self.free > 0 {
            self.push(bit);
        }
        self
    }

    /// What was written, without anything behind it.
    pub(crate) fn take(&mut self) -> Vec<u8> {
        self.free = 0;
        std::mem::take(&mut self.bytes)
    }

    /// With `rbsp_trailing_bits`.
    pub(crate) fn finish(&mut self) -> Vec<u8> {
        self.push(true);
        self.take()
    }
}

/// Adds the bytes that keep start codes out of a unit.
pub(crate) fn escape(payload: &[u8], unit: &mut Vec<u8>) {
    let mut zeros = 0;
    for &byte in payload {
        if zeros >= 2 && byte <= 3 {
            unit.push(3);
            zeros = 0;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        unit.push(byte);
    }
}

#[cfg(all(test, feature = "h264"))]
mod tests {
    use super::*;
    use crate::decoders::h264::bits::Fields;

    #[test]
    fn what_is_written_can_be_read() {
        let bytes = BitWriter::default().u(3, 5).ue(0).ue(17).se(-4).se(9).u(12, 0).finish();
        let mut fields = Fields::new(&bytes);
        assert_eq!(fields.bits(3), Ok(5));
        assert_eq!([fields.unsigned(), fields.unsigned()], [Ok(0), Ok(17)]);
        assert_eq!([fields.signed(), fields.signed()], [Ok(-4), Ok(9)]);
        assert_eq!(fields.bits(12), Ok(0));
        assert!(!fields.has_more());
    }
}
