//! `.dtshd`, what encoders for discs write: chunks of a name with 8 letters and a size of 8 bytes, one of which holds the frames. The others describe the stream, which its frames do themselves.

use alloc::{boxed::Box, format};
use core::ops::Range;

use super::open_frames;
use crate::{
    containers::{ContainerFormat, Demuxer},
    error::{Error, Result},
    input::Input,
    problem::{Problem, Problems},
};

const NAME_BYTES: usize = 8;
const HEADER_BYTES: usize = 2 * NAME_BYTES;
const SOUND: &[u8; NAME_BYTES] = b"STRMDATA";

/// The content of the chunk with the frames, which may go on behind the end of the file.
fn find_sound(input: &mut Input<'_>, start: u64) -> Result<Range<u64>> {
    let mut offset = start;
    loop {
        let header = input.exactly(offset, HEADER_BYTES, "the header of a chunk of DTS-HD")?;
        let (name, size) = header.split_at(NAME_BYTES);
        let size = size.first_chunk().map_or(0, |size| u64::from_be_bytes(*size));
        let content = offset + HEADER_BYTES as u64;
        let end = content.saturating_add(size);
        if name == SOUND {
            return Ok(content..end);
        }
        if !name.iter().all(u8::is_ascii_graphic) {
            return Err(Error::damaged("a chunk of DTS-HD has no name", offset));
        }
        if end > input.size() {
            return Err(Error::truncated("the file ends before the sound", input.size()));
        }
        offset = end;
    }
}

pub(in crate::containers) fn open<'a>(mut input: Input<'a>, start: u64) -> Result<Box<dyn Demuxer + 'a>> {
    let sound = find_sound(&mut input, start)?;
    let size = input.size();
    let mut problems = Problems::default();
    if let Some(missing) = sound.end.checked_sub(size).filter(|&missing| missing > 0) {
        let error = Error::truncated(format!("{missing} bytes are missing in the sound"), size);
        problems.push(Problem::of_container(&error));
    }
    let sound = sound.start..sound.end.min(size);
    Ok(Box::new(open_frames(input, ContainerFormat::DtsHd, sound, problems)?))
}
