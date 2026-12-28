//! The first look at the samples of PCM, which may be something else.

use core::ops::Range;

use crate::{
    containers::blocks::BlockFormat,
    error::Result,
    input::Input,
    media::{Codec, Endian, PcmEncoding},
};

const WORD_BYTES: u64 = 2;
/// Longer than the distance of all bursts, so that sound that was recorded from its middle on is recognized.
pub(super) const LOOK_BYTES: usize = 1 << 16;
/// Silence in front of the first burst that is looked over.
const MOST_SILENCE: u64 = 1 << 20;

/// Whether the samples look like the words of a digital output.
pub(super) fn is_like_pcm(endian: Endian, format: &BlockFormat) -> bool {
    const BITS: u8 = 16;
    let is_word =
        matches!(format.codec, Codec::Pcm(layout) if layout.encoding == PcmEncoding::Signed && layout.bits == BITS);
    is_word && endian == Endian::Little
}

pub(super) fn look_bytes(part: Range<u64>) -> usize {
    usize::try_from(part.end.saturating_sub(part.start)).map_or(LOOK_BYTES, |bytes| bytes.min(LOOK_BYTES))
}

/// Where the first sound is, or far enough behind the start.
pub(super) fn behind_silence(input: &mut Input<'_>, sound: Range<u64>) -> Result<u64> {
    let mut from = sound.start;
    while from < sound.end.min(sound.start + MOST_SILENCE) {
        let data = input.up_to(from, look_bytes(from..sound.end))?;
        if let Some(place) = data.iter().position(|&byte| byte != 0) {
            return Ok(from + place as u64 / WORD_BYTES * WORD_BYTES);
        }
        if data.is_empty() {
            break;
        }
        from += data.len() as u64;
    }
    Ok(from.min(sound.end))
}
