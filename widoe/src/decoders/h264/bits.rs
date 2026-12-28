//! Bits of a NAL unit: removing its escapes and the codes of clause 9.1.

use std::borrow::Cow;

use memchr::memmem;

use crate::decoders::{
    common::bit_reader::BitReader,
    h264::fault::{Fault, Result},
};

/// `emulation_prevention_three_byte` with the zeros in front of it.
const ESCAPE: &[u8] = &[0, 0, 3];

/// The payload of a unit without the bytes that keep start codes out of it.
pub(crate) fn unescape(payload: &[u8]) -> Cow<'_, [u8]> {
    let Some(first) = memmem::find(payload, ESCAPE) else {
        return Cow::Borrowed(payload);
    };
    let mut bytes = Vec::with_capacity(payload.len());
    let mut rest = payload;
    let mut next = Some(first);
    while let Some(position) = next {
        let (kept, behind) = rest.split_at(position + ESCAPE.len());
        bytes.extend_from_slice(&kept[..position + 2]);
        rest = behind;
        next = memmem::find(rest, ESCAPE);
    }
    bytes.extend_from_slice(rest);
    Cow::Owned(bytes)
}

/// Bits in front of `rbsp_stop_one_bit`, `None` when there is no such bit.
pub(crate) fn payload_bits(payload: &[u8]) -> Option<usize> {
    let last = payload.iter().rposition(|&byte| byte != 0)?;
    Some(last * 8 + 7 - payload[last].trailing_zeros() as usize)
}

/// Reads parameters and headers. Errors tell that the data ended.
#[derive(Clone)]
pub(crate) struct Fields<'a> {
    pub(crate) bits: BitReader<'a>,
    /// Where `rbsp_stop_one_bit` is.
    end: usize,
}

impl<'a> Fields<'a> {
    pub(crate) fn new(payload: &'a [u8]) -> Self {
        Self {
            bits: BitReader::new(payload),
            end: payload_bits(payload).unwrap_or(0),
        }
    }

    /// `more_rbsp_data`
    pub(crate) const fn has_more(&self) -> bool {
        self.bits.position() < self.end
    }

    const fn check(&self) -> Result<()> {
        if self.bits.position() > self.end {
            Err(Fault::Truncated)
        } else {
            Ok(())
        }
    }

    /// Up to 32 bits.
    pub(crate) fn bits(&mut self, count: u32) -> Result<u32> {
        let value = if count == 0 { 0 } else { self.bits.read(count) };
        self.check().map(|()| value)
    }

    pub(crate) fn flag(&mut self) -> Result<bool> {
        self.bits(1).map(|bit| bit != 0)
    }

    pub(crate) fn unsigned(&mut self) -> Result<u32> {
        let value = unsigned(&mut self.bits)?;
        self.check().map(|()| value)
    }

    /// A number up to `largest`, everything above is damage.
    pub(crate) fn up_to(&mut self, largest: u32, what: &'static str) -> Result<u32> {
        let value = self.unsigned()?;
        if value > largest {
            return Err(Fault::Invalid(what));
        }
        Ok(value)
    }

    pub(crate) fn signed(&mut self) -> Result<i32> {
        self.unsigned().map(to_signed)
    }

    pub(crate) fn signed_up_to(&mut self, largest: i32, what: &'static str) -> Result<i32> {
        let value = self.signed()?;
        if value < -largest || value > largest {
            return Err(Fault::Invalid(what));
        }
        Ok(value)
    }
}

/// `ue(v)`, clause 9.1.
#[inline]
pub(crate) fn unsigned(bits: &mut BitReader<'_>) -> Result<u32> {
    const LONGEST_PREFIX: u32 = 31;
    let window = bits.window();
    let zeros = window.leading_zeros();
    if 2 * zeros < BitReader::WINDOW_BITS {
        let length = 2 * zeros + 1;
        bits.skip(length);
        return Ok(((window >> (u64::BITS - length)) - 1) as u32);
    }
    if zeros > LONGEST_PREFIX {
        return Err(Fault::Invalid("H.264 number: too many zeros"));
    }
    bits.skip(zeros + 1);
    let rest = bits.read(zeros);
    Ok(((1_u64 << zeros) - 1 + u64::from(rest)) as u32)
}

/// Table 9-3.
#[inline]
pub(crate) const fn to_signed(code: u32) -> i32 {
    let half = code.div_ceil(2) as i32;
    if code & 1 == 0 { -half } else { half }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_are_removed() {
        assert_eq!(*unescape(&[1, 0, 0, 3, 1, 0, 0, 3]), [1, 0, 0, 1, 0, 0]);
        assert_eq!(*unescape(&[0, 0, 3, 0, 0, 3, 0]), [0, 0, 0, 0, 0]);
        assert!(matches!(unescape(&[0, 3, 0, 0, 1]), Cow::Borrowed(_)));
    }

    #[test]
    fn numbers_of_any_length() {
        let mut fields = Fields::new(&[0b1010_0110, 0b0100_0010, 0b1100_0000]);
        assert_eq!([(); 4].map(|()| fields.unsigned().unwrap()), [0, 1, 2, 3]);
        assert!(fields.has_more());
        assert_eq!(fields.unsigned(), Ok(4));
        assert!(!fields.has_more());
        assert_eq!(fields.unsigned(), Err(Fault::Truncated));

        // 31 zeros, a one and 31 bits more
        let mut bits = BitReader::new(&[0, 0, 0, 1, 0, 0, 0, 5, 0, 0]);
        assert_eq!(unsigned(&mut bits), Ok((1 << 31) - 1 + 2));
        assert_eq!([0, 1, 2, 3, 4].map(to_signed), [0, 1, -1, 2, -2]);
    }
}
