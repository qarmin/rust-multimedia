//! Which chunks of AVI a player can begin with, as its index tells or as the pictures look.

use alloc::vec::Vec;

use super::{
    layout::{HEADER_BYTES, Layout, number_at},
    walk::{SEARCH_BYTES, is_of_stream},
};
use crate::{containers::riff::Chunk, error::Result, input::Input};

impl Layout {
    /// `keys` are the places that an index lists and where it stands: it only knows the part of the file in front of it. Without one only the pictures themselves tell where a player can begin.
    pub(super) fn mark_keys(&mut self, input: &mut Input<'_>, keys: Option<(&[u64], u64)>) -> Result<()> {
        const LOOK_BYTES: usize = 1 << 10;
        let mut seen = [false; 100];
        for chunk in &mut self.chunks {
            let is_first = seen
                .get_mut(chunk.stream())
                .is_some_and(|seen| !core::mem::replace(seen, true));
            chunk.is_key = !chunk.has_pictures()
                || is_first
                || if let Some((keys, _)) = keys.filter(|&(_, end)| chunk.start < end) {
                    keys.binary_search(&chunk.start).is_ok()
                } else {
                    let len = chunk.size.min(LOOK_BYTES as u64) as usize;
                    begins_anew(input.up_to(chunk.start, len)?)
                };
        }
        Ok(())
    }
}

/// Places of the bodies of all chunks that a player can begin with, in their order.
pub(super) fn read_keys(input: &mut Input<'_>, index: Chunk, layout: &Layout) -> Result<Vec<u64>> {
    const ENTRY_BYTES: usize = 16;
    const IS_KEY: u32 = 0x10;
    // Places are counted from the name of the list or from the start of the file, which the first entry tells.
    let mut base = None;
    let mut keys = Vec::new();
    let mut offset = index.start;
    while offset < index.end() {
        let len = (index.end() - offset).min(SEARCH_BYTES as u64) as usize;
        let data = input.up_to(offset, len)?;
        for entry in data.as_chunks::<ENTRY_BYTES>().0 {
            if !entry.first_chunk().is_some_and(|&id| is_of_stream(id)) {
                continue;
            }
            let [flags, place] = [4, 8].map(|field| number_at(entry, field).unwrap_or(0));
            let place = i64::from(place) + HEADER_BYTES as i64;
            let first = layout.chunks.first().map_or(0, |chunk| chunk.start.cast_signed());
            let base = *base.get_or_insert(first - place);
            if flags & IS_KEY != 0 {
                keys.push(place.saturating_add(base).cast_unsigned());
            }
        }
        offset += len as u64;
    }
    keys.sort_unstable();
    Ok(keys)
}

/// Whether a picture of MPEG-4, H.264 or JPEG needs no other one.
fn begins_anew(data: &[u8]) -> bool {
    const JPEG: [u8; 2] = [0xff, 0xd8];
    const PICTURE_OF_MPEG_4: u8 = 0xb6;
    if data.starts_with(&JPEG) {
        return true;
    }
    for window in data.windows(5) {
        let &[0, 0, 1, code, next] = window else { continue };
        if code == PICTURE_OF_MPEG_4 {
            return next >> 6 == 0;
        }
        // A picture that begins anew, or the description in front of one.
        if code & 0x80 == 0 && code & 0x60 != 0 && matches!(code & 0x1f, 5 | 7) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_that_begin_anew_are_known() {
        assert!(begins_anew(&[0xff, 0xd8, 0xff]));
        assert!(begins_anew(&[0, 0, 1, 0xb6, 0x10, 0]));
        assert!(!begins_anew(&[0, 0, 1, 0xb6, 0x50, 0]));
        assert!(begins_anew(&[0, 0, 0, 1, 0x67, 0x42]));
        assert!(!begins_anew(&[0, 0, 0, 1, 0x41, 0x9a]));
    }
}
