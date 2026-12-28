//! What VP8 adds to the boolean decoder: signed values and the end of a partition.

pub(super) use crate::decoders::common::bool_decoder::BoolDecoder;

/// Zero bytes the decoder may read behind the data, and nonzero ones it may leave unread. The format does not say how
/// an encoder ends a partition, so only a clear mismatch counts as damage.
const TOLERATED_BYTES: usize = 8;

pub(super) trait HeaderBits {
    /// Magnitude, then sign.
    fn signed(&mut self, bits: u32) -> i32;

    /// Zero unless a flag announces a value.
    fn optional_signed(&mut self, bits: u32) -> i32;

    /// Whether what was read fits the length of the data.
    fn is_plausible_end(&self) -> bool;
}

impl HeaderBits for BoolDecoder<'_> {
    fn signed(&mut self, bits: u32) -> i32 {
        let value = self.literal(bits) as i32;
        if self.flag() { -value } else { value }
    }

    fn optional_signed(&mut self, bits: u32) -> i32 {
        if self.flag() { self.signed(bits) } else { 0 }
    }

    fn is_plausible_end(&self) -> bool {
        let consumed = self.consumed_bytes();
        let rest = self.data().get(consumed + TOLERATED_BYTES..).unwrap_or_default();
        consumed <= self.data().len() + TOLERATED_BYTES && rest.iter().all(|&byte| byte == 0)
    }
}
