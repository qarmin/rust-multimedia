//! When the pictures at the end are shown, which for few pictures may be seconds after the times of their tags.

use super::{Role, TagPlace, tag::TAG_HEADER_BYTES};
use crate::{error::Result, input::Input};

/// Pictures at the end that are looked at. No codec shows one after more others.
const LOOKED_AT: usize = 16;
/// The kinds of codec and packet with the time between decoding and display behind them.
const LONGEST_START: usize = 8;

/// In milliseconds, `None` without pictures.
pub(super) fn last_shown(input: &mut Input<'_>, tags: &[TagPlace]) -> Result<Option<i64>> {
    let mut last = None;
    let pictures = tags.iter().rev().filter(|tag| tag.role == Role::Picture);
    for tag in pictures.take(LOOKED_AT) {
        let bytes = LONGEST_START.min(tag.bytes as usize);
        let start = input.up_to(tag.offset + TAG_HEADER_BYTES as u64, bytes)?;
        last = last.max(tag.time.map(|time| i64::from(time) + i64::from(delay(start))));
    }
    Ok(last)
}

/// Milliseconds from the time of the tag to the display.
fn delay(body: &[u8]) -> i32 {
    const H264: u8 = 7;
    const HEVC: u8 = 12;
    const CODEC: u8 = 0xF;
    const FRAMES: u8 = 1;
    /// A `FourCC` instead of a number.
    const NEW_FORM: u8 = 0x80;
    let bytes = match *body {
        [first, _, _, _, _, a, b, c, ..] if first & (NEW_FORM | CODEC) == NEW_FORM | FRAMES => {
            let has_delay = matches!(body.get(1..5), Some(b"avc1" | b"hvc1" | b"vvc1"));
            has_delay.then_some([a, b, c])
        }
        [first, FRAMES, a, b, c, ..] if first & NEW_FORM == 0 && matches!(first & CODEC, H264 | HEVC) => {
            Some([a, b, c])
        }
        _ => None,
    };
    bytes.map_or(0, |[a, b, c]| i32::from_be_bytes([a, b, c, 0]) >> 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_of_both_forms() {
        assert_eq!(delay(&[0x27, 1, 0, 0x17, 0x70, 0, 0, 0]), 6000);
        assert_eq!(delay(&[0x27, 1, 0xFF, 0xFF, 0xFF]), -1);
        assert_eq!(delay(&[0x17, 0, 0, 0x17, 0x70, 0, 0, 0]), 0);
        assert_eq!(delay(&[0x22, 1, 0, 0x17, 0x70, 0, 0, 0]), 0);
        assert_eq!(delay(b"\xA1hvc1\x00\x00\x50"), 80);
        assert_eq!(delay(b"\xA1av01\x00\x00\x50"), 0);
        assert_eq!(delay(b"\xA3hvc1\x00\x00\x50"), 0);
    }
}
