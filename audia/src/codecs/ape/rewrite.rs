//! Silent frames for repaired files.

use alloc::{vec, vec::Vec};

use super::{FrameHeader, Numbers, Size, Version};
use crate::{
    control::Cancel,
    error::{Error, Result},
};

/// Behind the marks of a silent frame nothing is read but the start of the range coder.
const EMPTY_BYTES: usize = 8;

/// A frame of `samples` silent samples in the order of reading.
pub(crate) fn silent_frame(
    version: Version,
    channels: u16,
    bits: u16,
    samples: u32,
    cancel: &Cancel,
) -> Result<Vec<u8>> {
    let sound_bytes = u64::from(samples) * u64::from(channels) * u64::from(bits / 8);
    let checksum = checksum_of_silence(sound_bytes, bits, cancel)?;
    let special = match channels {
        1 => FrameHeader::LEFT_IS_SILENT,
        2 => FrameHeader::LEFT_IS_SILENT | FrameHeader::RIGHT_IS_SILENT,
        _ => 0,
    };
    if special != 0 && version >= Version::SPECIAL_FRAMES {
        let mut frame = [
            (checksum | FrameHeader::HAS_SPECIAL).to_be_bytes(),
            special.to_be_bytes(),
        ]
        .concat();
        frame.resize(frame.len() + EMPTY_BYTES, 0);
        return Ok(frame);
    }

    // A zero is always the first of all numbers that are possible, so the range coder writes nothing but zeros. Reading them tells how many.
    let mut numbers = Numbers::new(&[0; 2], version).map_err(|fault| Error::damaged(fault, 0))?;
    let mut size = Size::default();
    for index in 0..samples as usize {
        cancel.check_step(index)?;
        let before = size;
        for _ in 0..channels {
            size = before;
            numbers.next(&mut size).map_err(|fault| Error::damaged(fault, 0))?;
        }
    }
    let mut frame = checksum.to_be_bytes().to_vec();
    frame.resize(frame.len() + numbers.used_bytes() + EMPTY_BYTES, 0);
    Ok(frame)
}

fn checksum_of_silence(mut bytes: u64, bits: u16, cancel: &Cancel) -> Result<u32> {
    const PIECE_BYTES: usize = 1 << 16;
    let piece = vec![if bits == 8 { 0x80 } else { 0 }; PIECE_BYTES];
    let mut hasher = crc32fast::Hasher::new();
    while bytes > 0 {
        cancel.check()?;
        let len = bytes.min(PIECE_BYTES as u64) as usize;
        hasher.update(piece.get(..len).unwrap_or(&piece));
        bytes -= len as u64;
    }
    Ok(hasher.finalize() >> 1)
}
