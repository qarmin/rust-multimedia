//! What the codecs of the MPEG family before H.264 share: bits, codes, the transform and whole macroblock pictures.

#![expect(
    clippy::indexing_slicing,
    reason = "indices are bounded by masks, table sizes and clamped coordinates; a mistake is caught by `Guarded`"
)]

pub mod bits;
pub mod order;
pub mod picture;
pub mod scan;
pub mod transform;

use memchr::memmem;

/// Coefficients or samples of 8x8.
pub type Block = [i32; 64];

const START_CODE_PREFIX: &[u8] = &[0, 0, 1];

/// Parts of a stream, each from its start code to the next one: offset, code and data.
pub fn sections(data: &[u8]) -> impl Iterator<Item = (usize, u8, &[u8])> {
    let find = move |from: usize| Some(from + memmem::find(data.get(from..)?, START_CODE_PREFIX)?);
    let mut next = find(0);
    std::iter::from_fn(move || {
        let start = next?;
        let body = start + START_CODE_PREFIX.len() + 1;
        next = find(body);
        let code = *data.get(body - 1)?;
        Some((start, code, data.get(body..next.unwrap_or(data.len()))?))
    })
}

/// Where the first start code should have been: there is something else than zeros in front of the first one. Such a packet
/// is the end of another one, as an index that does not fit the data makes it.
pub fn has_foreign_start(data: &[u8]) -> bool {
    let start = data.iter().position(|&byte| byte != 0).unwrap_or(data.len());
    start < START_CODE_PREFIX.len() - 1 || data.get(start) != Some(&1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_reach_to_the_next_start_code() {
        let data = [9, 0, 0, 0, 1, 7, 5, 6, 0, 0, 1, 8, 0, 0, 1];
        let found: Vec<_> = sections(&data).collect();
        assert_eq!(found, [(2, 7, &[5, 6][..]), (8, 8, &[])]);
    }
}
