use md5::{Digest, Md5};

use super::header::Header;
use crate::{
    error::{Error, Result},
    input::Input,
};

/// Compares the MD5 of the file, which programs call a quick verification. It is of the original header, the frames, the original end, the header and the offsets, in this order.
pub(super) fn verify(input: &mut Input<'_>, header: &Header) -> Result<()> {
    const PIECE_BYTES: u64 = 1 << 16;
    let (Some(stored), Some(sound_bytes)) = (&header.stored_md5, header.sound_bytes) else {
        return Ok(());
    };
    let end = header
        .sound_start
        .saturating_add(sound_bytes)
        .saturating_add(header.original_end_bytes.into());
    let mut md5 = Md5::new();
    let parts = [
        header.original_start.start..end,
        stored.header.clone(),
        header.table.clone(),
    ];
    for part in parts {
        let mut place = part.start;
        while place < part.end {
            let len = (part.end - place).min(PIECE_BYTES);
            md5.update(input.exactly(place, len as usize, "what the MD5 of the file is of")?);
            place += len;
        }
    }
    if <[u8; 16]>::from(md5.finalize()) == stored.value {
        return Ok(());
    }
    let what = "the file is not the one whose MD5 its header has";
    Err(Error::damaged(what, header.original_start.start))
}
