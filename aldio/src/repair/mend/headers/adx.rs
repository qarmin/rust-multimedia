//! The header of ADX: with the right byte the mark behind the last block is found and tells where the file ends.

use crate::{
    bytes::ByteReader,
    containers::adx::{SAMPLE_BITS, WITH_ONE_FILTER, is_start, start_of_sound},
    error::Result,
    input::Input,
    media::{AdpcmKind, Endian},
};

/// Of the exponential steps, which are not decoded but have the same header.
const WITH_EXPONENTIAL_STEPS: u8 = 4;
/// Nothing, and the two kinds of encryption.
const KNOWN_FLAGS: [u8; 3] = [0, 8, 9];
/// Stands behind the last block, in front of a size of 16 bits.
const END: [u8; 2] = [0x80, 1];
const END_BYTES: usize = END.len() + size_of::<u16>();

/// Where the sound begins, how many bytes all blocks have and how many those of one place.
fn layout(head: &[u8]) -> Option<(u64, u64, u64)> {
    let sound = start_of_sound(head).filter(|_| is_start(head))?;
    let mut reader = ByteReader::new(head, 0, Endian::Big, "the header of ADX");
    reader.bytes(2 * size_of::<u16>()).ok()?;
    let [encoding, block_bytes, bits, channels] = reader.array().ok()?;
    let sample_rate = reader.u32().ok()?;
    let samples = u64::from(reader.u32().ok()?);
    let _cutoff = reader.u16().ok()?;
    let [_version, flags] = reader.array().ok()?;
    // Bytes with several sensible values are not believed to be wrong, so that healthy files of another kind stay what they are.
    let is_known = matches!(
        encoding,
        AdpcmKind::ADX_WITH_FILTERS | WITH_ONE_FILTER | WITH_EXPONENTIAL_STEPS
    ) && u64::from(block_bytes) == AdpcmKind::ADX_BLOCK_BYTES
        && bits == SAMPLE_BITS
        && channels > 0
        && sample_rate > 0
        && samples > 0
        && KNOWN_FLAGS.contains(&flags);
    let blocks = u64::from(block_bytes) * u64::from(channels);
    let samples_of_block = AdpcmKind::Adx.samples_in(blocks, channels.into());
    (is_known && samples_of_block > 0).then(|| (sound as u64, samples.div_ceil(samples_of_block) * blocks, blocks))
}

pub(super) fn is_whole(input: &mut Input<'_>, start: u64, head: &[u8], size: u64) -> Result<bool> {
    let Some((sound, bytes, blocks)) = layout(head) else {
        return Ok(false);
    };
    // ffmpeg counts the mark as a block when there is one channel.
    for end in [sound + bytes, sound + bytes - blocks] {
        if end >= size {
            continue;
        }
        let mark = input.up_to(start + end, END_BYTES)?;
        if let Some(&[high, low]) = mark.strip_prefix(&END).and_then(<[u8]>::first_chunk::<2>)
            && end + END_BYTES as u64 + u64::from(u16::from_be_bytes([high, low])) == size
        {
            return Ok(true);
        }
    }
    Ok(false)
}
