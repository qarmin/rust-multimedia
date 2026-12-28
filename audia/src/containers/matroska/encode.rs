//! Elements as they are written.

use alloc::vec::Vec;
pub(crate) fn id_bytes(id: u32) -> Vec<u8> {
    let bytes = id.to_be_bytes();
    let zeros = bytes.iter().take_while(|&&byte| byte == 0).count();
    bytes.iter().copied().skip(zeros).collect()
}

/// A size or the number of a track in the shortest form.
pub(crate) fn number(value: u64) -> Vec<u8> {
    // All bits set would mean that a size is unknown.
    let len = (1..=8_u32).find(|len| value < (1 << (7 * len)) - 1).unwrap_or(8);
    let marked = value | 1 << (7 * len);
    marked.to_be_bytes().iter().copied().skip(8 - len as usize).collect()
}

/// The start of an element with `size` bytes.
pub(crate) fn header(id: u32, size: u64) -> Vec<u8> {
    let mut data = id_bytes(id);
    data.extend(number(size));
    data
}

pub(crate) fn element(id: u32, body: &[u8]) -> Vec<u8> {
    let mut data = header(id, body.len() as u64);
    data.extend(body);
    data
}

pub(crate) fn uint(id: u32, value: u64) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    let zeros = (value.leading_zeros() as usize / 8).min(bytes.len() - 1);
    element(id, bytes.get(zeros..).unwrap_or(&bytes))
}
