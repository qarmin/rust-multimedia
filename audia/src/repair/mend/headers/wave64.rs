//! The headers of Wave64: names of 16 bytes and sizes of 64 bits that count the header.

use super::{MAX_CHUNKS, is_name, is_pcm_format};
use crate::{
    containers::{WAVE64_GUID_TAIL, WAVE64_RIFF_GUID},
    error::Result,
    input::Input,
    media::Endian,
};

const NAME_BYTES: usize = 16;
const HEADER_BYTES: usize = NAME_BYTES + size_of::<u64>();
/// Name and size of the file and the name of its kind.
const FORM_BYTES: usize = HEADER_BYTES + NAME_BYTES;
const ALIGNMENT: u64 = 8;
/// A description with an empty extension.
const FORMAT_BYTES: usize = 18;
const PADDED_FORMAT_BYTES: usize = FORMAT_BYTES.next_multiple_of(ALIGNMENT as usize);

/// The four letters of a name that is made like all others.
fn letters(name: &[u8]) -> Option<[u8; 4]> {
    let (&letters, tail) = name.get(..NAME_BYTES)?.split_first_chunk()?;
    (tail == WAVE64_GUID_TAIL).then_some(letters)
}

/// Name and size of a chunk, the latter with the header.
fn read_header(header: &[u8]) -> Option<([u8; 4], u64)> {
    let size = u64::from_le_bytes(*header.get(NAME_BYTES..)?.first_chunk()?);
    let id = letters(header).filter(|&id| is_name(id))?;
    (size >= HEADER_BYTES as u64).then_some((id, size))
}

/// Where the chunk of sound ends in a file of `size` bytes, when everything in front of it is right.
fn end_of_sound(head: &[u8], size: u64) -> Option<u64> {
    let form = head.strip_prefix(&WAVE64_RIFF_GUID)?;
    let told = u64::from_le_bytes(*form.first_chunk()?);
    if told != size || letters(head.get(HEADER_BYTES..)?)? != *b"wave" {
        return None;
    }
    let mut is_described = false;
    let mut place = FORM_BYTES;
    for _ in 0..MAX_CHUNKS {
        let (id, bytes) = read_header(head.get(place..)?)?;
        let end = (place as u64).checked_add(bytes).filter(|&end| end <= size)?;
        if id == *b"data" {
            return (is_described && bytes > HEADER_BYTES as u64).then_some(end);
        }
        if id == *b"fmt " {
            let body = head.get(place + HEADER_BYTES..usize::try_from(end).ok()?)?;
            // ffmpeg counts the padding of the description.
            let body = if body.len() == PADDED_FORMAT_BYTES {
                body.get(..FORMAT_BYTES)?
            } else {
                body
            };
            if !is_pcm_format(body, Endian::Little) {
                return None;
            }
            is_described = true;
        }
        place = usize::try_from(end.checked_next_multiple_of(ALIGNMENT)?).ok()?;
    }
    None
}

pub(super) fn is_whole(input: &mut Input<'_>, start: u64, head: &[u8], size: u64) -> Result<bool> {
    let Some(mut end) = end_of_sound(head, size) else {
        return Ok(false);
    };
    for _ in 0..MAX_CHUNKS {
        let next = end.next_multiple_of(ALIGNMENT);
        if end == size || next == size {
            return Ok(true);
        }
        let header = input.up_to(start + next, HEADER_BYTES)?;
        let behind = read_header(header).and_then(|(_, bytes)| next.checked_add(bytes));
        let Some(behind) = behind.filter(|&behind| behind <= size) else {
            return Ok(false);
        };
        end = behind;
    }
    Ok(false)
}
