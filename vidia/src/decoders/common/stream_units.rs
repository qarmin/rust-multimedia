//! What the search for lost streams needs to know of their NAL units, in terms that H.264 and HEVC share.

use memchr::memmem;

/// Length fields of this size are the only ones that are searched for.
pub const LENGTH_BYTES: usize = 4;
/// Slice headers fit, even those with a table of weights.
pub const HEADER_BYTES: usize = 1024;
/// Pictures that follow each other in decoding order are not shown further apart than this.
const MAX_ORDER_STEP: u32 = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slice {
    /// Holds the first block of a picture.
    pub is_first: bool,
    pub is_key: bool,
    /// Nothing after this picture refers to anything before it.
    pub restarts: bool,
    /// `frame_num` of H.264, which counts reference pictures, or the low bits of the picture order count of HEVC.
    pub number: u32,
    pub modulus: u32,
    pub is_counter: bool,
    /// For a field, whether it is the bottom one.
    pub bottom_field: Option<bool>,
}

impl Slice {
    /// Whether this slice may come right after `before` in the stream.
    pub const fn continues(&self, before: &Self) -> bool {
        let ahead = (self.number + self.modulus - before.number % before.modulus) % self.modulus;
        let is_near = if self.is_counter {
            ahead <= 1
        } else {
            ahead <= MAX_ORDER_STEP || self.modulus - ahead <= MAX_ORDER_STEP
        };
        self.restarts || is_near
    }

    /// The other field of the same frame.
    pub fn completes(&self, first: &Self) -> bool {
        let parities = self.bottom_field.zip(first.bottom_field);
        self.is_first && self.number == first.number && parities.is_some_and(|(second, first)| second != first)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitKind {
    Slice(Slice),
    /// Belongs to the picture after it: parameter sets, delimiter, supplemental information.
    Before,
    /// Belongs to the picture in front of it.
    After,
}

/// The unit with a length field at `start`.
pub fn unit_at(data: &[u8], start: usize) -> Option<&[u8]> {
    unit_with_length_of(LENGTH_BYTES, data, start)
}

/// The unit at `start` behind a length field of up to four bytes.
pub fn unit_with_length_of(bytes: usize, data: &[u8], start: usize) -> Option<&[u8]> {
    let (length, rest) = data.get(start..)?.split_at_checked(bytes)?;
    let length = length.iter().fold(0, |length, &byte| length << 8 | usize::from(byte));
    rest.get(..length)
}

/// A unit without the zeros that some cameras fill it up with, although only the padding of a byte stream may have them. `None`
/// when there are more of them.
pub fn without_filling(unit: &[u8]) -> Option<&[u8]> {
    const MOST: usize = 16;
    let filling = unit.iter().rev().take_while(|&&byte| byte == 0).count();
    unit.get(..unit.len() - filling).filter(|_| filling <= MOST)
}

/// Two zero bytes are followed by at least a 3 everywhere inside a unit.
pub fn has_start_code(unit: &[u8]) -> bool {
    memmem::find_iter(unit, &[0, 0]).any(|zeros| unit.get(zeros + 2).is_none_or(|&next| next < 3))
}

/// Size of the messages of supplemental information has to match the unit.
pub fn is_message(payload: &[u8], length: usize) -> bool {
    let kind = payload.iter().take_while(|&&byte| byte == u8::MAX).count();
    let mut size = 0;
    for &byte in payload.iter().skip(kind + 1) {
        size += usize::from(byte);
        if byte != u8::MAX {
            return size > 0 && size < length;
        }
    }
    false
}
