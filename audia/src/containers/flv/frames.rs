//! Takes tags apart that hold several frames of MPEG audio, as some encoders end a file.

use alloc::vec::Vec;

use super::Entry;
use crate::{codecs::mpeg::header::FrameHeader, error::Result, input::Input};

/// `start` is that of the first packet, whose length is the usual one.
pub(super) fn split(input: &mut Input<'_>, start: &[u8], entries: Vec<Entry>) -> Result<Vec<Entry>> {
    let first = FrameHeader::parse(start);
    let Some((first, usual)) = first.and_then(|header| Some((header, header.frame_bytes(None)?))) else {
        return Ok(entries);
    };
    // One byte of padding.
    let is_long = |entry: &Entry| entry.bytes as usize > usual + 1;
    if !entries.iter().any(is_long) {
        return Ok(entries);
    }
    let mut frames = Vec::with_capacity(entries.len());
    for mut entry in entries {
        while is_long(&entry) {
            let header = FrameHeader::parse(input.up_to(entry.offset, FrameHeader::BYTES)?);
            let header = header.filter(|header| header.is_same_stream(first));
            let bytes = header.and_then(|header| u32::try_from(header.frame_bytes(None)?).ok());
            let Some(bytes) = bytes.filter(|&bytes| bytes > 0 && bytes < entry.bytes) else {
                break;
            };
            let next = input.up_to(entry.offset + u64::from(bytes), FrameHeader::BYTES)?;
            if !FrameHeader::parse(next).is_some_and(|header| header.is_same_stream(first)) {
                break;
            }
            frames.push(Entry { bytes, ..entry });
            entry.offset += u64::from(bytes);
            entry.bytes -= bytes;
        }
        frames.push(entry);
    }
    Ok(frames)
}
