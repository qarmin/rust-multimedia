//! Frames of DTS under the tag of PCM, as copies of discs of music have them. They are recognized, so that nobody takes them for sound.

use super::look::{behind_silence, is_like_pcm, look_bytes};
use crate::{
    containers::blocks::BlockFile,
    error::Result,
    input::Input,
    media::{Codec, CodecId},
};

const CODEC: Codec = Codec::Other(CodecId::Named("dts"));
const SYNC_BYTES: usize = 4;
/// The first bytes of a frame with 14 and with 16 bits in a word, each in both orders of bytes.
const SYNCS: [[u8; SYNC_BYTES]; 4] = [
    [0xff, 0x1f, 0x00, 0xe8],
    [0x1f, 0xff, 0xe8, 0x00],
    [0xfe, 0x7f, 0x01, 0x80],
    [0x7f, 0xfe, 0x80, 0x01],
];
/// Frames at the same distance that make it sure.
const SURE_FRAMES: usize = 4;

/// Describes the sound as what it is; its length stays that of the PCM.
pub(super) fn describe(input: &mut Input<'_>, file: &mut BlockFile) -> Result<()> {
    if input.is_endless() || !is_like_pcm(file.endian, &file.format) {
        return Ok(());
    }
    let sound = file.start..file.start.saturating_add(file.bytes);
    let from = behind_silence(input, sound.clone())?;
    let data = input.up_to(from, look_bytes(from..sound.end))?;
    if SYNCS.iter().any(|&sync| is_regular(data, sync)) {
        file.told_samples = file.samples();
        file.format.codec = CODEC;
    }
    Ok(())
}

fn is_regular(data: &[u8], sync: [u8; SYNC_BYTES]) -> bool {
    let is_sync = |place| data.get(place..place + SYNC_BYTES) == Some(&sync);
    let mut places = memchr::memmem::find_iter(data, &sync);
    let Some(mut first) = places.next() else {
        return false;
    };
    // The same bytes may also stand inside of a frame.
    places.any(|place| {
        let distance = place - first;
        let is_found = (2..SURE_FRAMES).all(|index| is_sync(first + index * distance));
        first = place;
        is_found
    })
}

#[cfg(test)]
mod tests {
    use alloc::{vec, vec::Vec};

    use super::*;

    const DISTANCE: usize = 4096;

    fn frames(count: usize) -> Vec<u8> {
        let mut data = vec![0x55; 300 + count * DISTANCE];
        for index in 0..count {
            data[300 + index * DISTANCE..][..SYNC_BYTES].copy_from_slice(&SYNCS[0]);
        }
        data
    }

    #[test]
    fn frames_have_to_follow_each_other() {
        assert!(is_regular(&frames(SURE_FRAMES), SYNCS[0]));
        assert!(!is_regular(&frames(SURE_FRAMES - 1), SYNCS[0]));
        assert!(!is_regular(&frames(SURE_FRAMES), SYNCS[2]));
    }

    #[test]
    fn irregular_places_are_chance() {
        let mut data = frames(SURE_FRAMES);
        data[300 + 2 * DISTANCE] = 0;
        assert!(!is_regular(&data, SYNCS[0]));
    }
}
