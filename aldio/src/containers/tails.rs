//! Recognizes files whose sound does not tell what it is by what stands behind it, when their start is lost.

use memchr::memmem;

use super::ContainerFormat;
use crate::{error::Result, input::Input};

/// How far from the end chunks are looked for.
const SEARCHED_BYTES: u64 = 1 << 22;
const PIECE_BYTES: usize = 1 << 16;

/// The format whose end the file has, unless its start is anywhere in the file. Only for sizes that lead exactly to the end, because the whole file is read for the answer.
/// Even a short header of ADX has so many bytes in front of its `(c)CRI`.
#[cfg(feature = "adx")]
const ADX_BYTES_BEFORE_MARK: u64 = 30;

pub(super) fn find(input: &mut Input<'_>, start: u64) -> Result<Option<ContainerFormat>> {
    #[cfg(feature = "adx")]
    if has_end_of_adx(input, start)? && !contains(input, start + ADX_BYTES_BEFORE_MARK, b"(c)CRI", |_| true)? {
        return Ok(Some(ContainerFormat::Adx));
    }
    #[cfg(feature = "wav")]
    if has_end_of_riff(input, start)?
        && !contains(input, start, b"RIFF", is_riff)?
        && !contains(input, start, b"WAVE", |_| true)?
    {
        return Ok(Some(ContainerFormat::Wav));
    }
    #[cfg(feature = "avi")]
    if has_end_of_avi(input, start)? && !contains(input, start, b"RIFF", is_riff)? {
        return Ok(Some(ContainerFormat::Avi));
    }
    #[cfg(feature = "aiff")]
    if has_end_of_aiff(input, start)? && !contains(input, start, b"FORM", is_riff)? {
        return Ok(Some(ContainerFormat::Aiff));
    }
    #[cfg(feature = "caf")]
    if has_end_of_caf(input, start)? && !contains(input, start, b"caff\0\x01", |_| true)? {
        return Ok(Some(ContainerFormat::Caf));
    }
    Ok(None)
}

/// Whether `name` is anywhere, with something behind it that `accept` takes.
fn contains(input: &mut Input<'_>, start: u64, name: &[u8], accept: impl Fn(&[u8]) -> bool) -> Result<bool> {
    const BEHIND: usize = 16;
    let finder = memmem::Finder::new(name);
    let mut offset = start;
    while offset < input.size() {
        let data = input.up_to(offset, PIECE_BYTES + BEHIND)?;
        if finder
            .find_iter(data)
            .any(|place| accept(data.get(place + name.len()..).unwrap_or_default()))
        {
            return Ok(true);
        }
        offset += PIECE_BYTES as u64;
    }
    Ok(false)
}

/// Behind the size the kind of the file has four letters.
#[cfg(any(feature = "wav", feature = "aiff"))]
fn is_riff(behind: &[u8]) -> bool {
    let kind = behind.get(size_of::<u32>()..).and_then(<[u8]>::first_chunk::<4>);
    kind.is_some_and(|kind| kind.iter().all(|byte| byte.is_ascii_graphic() || *byte == b' '))
}

/// Whether a chunk with this name ends the file. `body` is what it begins with, `read_size` takes the size from its front.
#[cfg(any(feature = "wav", feature = "aiff", feature = "caf"))]
fn has_last_chunk(
    input: &mut Input<'_>,
    start: u64,
    name: [u8; 4],
    read_size: fn(&[u8]) -> Option<(u64, &[u8])>,
    is_body: fn(&[u8]) -> bool,
) -> Result<bool> {
    const LOOKED_AT: usize = 32;
    let finder = memmem::Finder::new(&name);
    let end = input.size();
    let mut offset = end.saturating_sub(SEARCHED_BYTES).max(start);
    while offset < end {
        let data = input.up_to(offset, PIECE_BYTES + LOOKED_AT)?;
        for place in finder.find_iter(data) {
            let chunk = data.get(place + name.len()..).unwrap_or_default();
            let Some((size, body)) = read_size(chunk) else {
                continue;
            };
            let body_start = offset + (place + name.len() + chunk.len() - body.len()) as u64;
            let chunk_end = body_start.saturating_add(size);
            // Chunks have an even length, although not all programs write the last byte.
            if (chunk_end == end || chunk_end.checked_add(size % 2) == Some(end)) && is_body(body) {
                return Ok(true);
            }
        }
        offset += PIECE_BYTES as u64;
    }
    Ok(false)
}

#[cfg(any(feature = "wav", feature = "aiff"))]
fn has_id3(body: &[u8]) -> bool {
    super::foreign_tags::id3v2_bytes(body).is_some()
}

#[cfg(feature = "wav")]
fn has_end_of_riff(input: &mut Input<'_>, start: u64) -> Result<bool> {
    fn size(chunk: &[u8]) -> Option<(u64, &[u8])> {
        let (size, body) = chunk.split_first_chunk()?;
        Some((u32::from_le_bytes(*size).into(), body))
    }
    Ok(
        has_last_chunk(input, start, *b"LIST", size, |body| body.starts_with(b"INFO"))?
            || has_last_chunk(input, start, *b"id3 ", size, has_id3)?
            || has_last_chunk(input, start, *b"ID3 ", size, has_id3)?,
    )
}

/// The table of chunks, whose names have the number of the stream in front.
#[cfg(feature = "avi")]
fn has_end_of_avi(input: &mut Input<'_>, start: u64) -> Result<bool> {
    const ENTRY_BYTES: u64 = 16;
    has_last_chunk(
        input,
        start,
        *b"idx1",
        |chunk| {
            let (size, body) = chunk.split_first_chunk()?;
            let size = u64::from(u32::from_le_bytes(*size));
            (size > 0 && size.is_multiple_of(ENTRY_BYTES)).then_some((size, body))
        },
        |body| matches!(body, [first, second, ..] if first.is_ascii_digit() && second.is_ascii_digit()),
    )
}

#[cfg(feature = "aiff")]
fn has_end_of_aiff(input: &mut Input<'_>, start: u64) -> Result<bool> {
    fn size(chunk: &[u8]) -> Option<(u64, &[u8])> {
        let (size, body) = chunk.split_first_chunk()?;
        Some((u32::from_be_bytes(*size).into(), body))
    }
    has_last_chunk(input, start, *b"ID3 ", size, has_id3)
}

/// The table of packets, which most programs write last because they only know it then.
#[cfg(feature = "caf")]
fn has_end_of_caf(input: &mut Input<'_>, start: u64) -> Result<bool> {
    const HEADER_BYTES: u64 = 24;
    has_last_chunk(
        input,
        start,
        *b"pakt",
        |chunk| {
            let (size, body) = chunk.split_first_chunk()?;
            Some((u64::from_be_bytes(*size), body)).filter(|&(size, _)| size >= HEADER_BYTES)
        },
        |body| {
            let numbers = body.as_chunks::<8>().0;
            // The number of packets and that of samples.
            numbers.len() >= 2
                && numbers
                    .iter()
                    .take(2)
                    .all(|&number| (1..1 << 40).contains(&u64::from_be_bytes(number)))
        },
    )
}

/// The mark of the end, its size and that many bytes of padding, behind blocks.
#[cfg(feature = "adx")]
fn has_end_of_adx(input: &mut Input<'_>, start: u64) -> Result<bool> {
    const MARK: [u8; 2] = [0x80, 1];
    /// Games fill up sectors of 2048 bytes.
    const LONGEST: u64 = 1 << 12;
    const BLOCK_BYTES: usize = 18;
    const BLOCKS: usize = 64;
    let from = input.size().saturating_sub(LONGEST).max(start);
    let data = input.up_to(from, LONGEST as usize)?;
    let mark = memmem::rfind_iter(data, &MARK).find(|&place| {
        let behind = data.get(place + MARK.len()..).unwrap_or_default();
        behind.split_first_chunk().is_some_and(|(&size, padding)| {
            usize::from(u16::from_be_bytes(size)) == padding.len() && padding.iter().all(|&byte| byte == 0)
        })
    });
    let Some(mark) = mark.map(|place| from + place as u64) else {
        return Ok(false);
    };
    let Some(blocks) = mark
        .checked_sub((BLOCKS * BLOCK_BYTES) as u64)
        .filter(|&blocks| blocks >= start)
    else {
        return Ok(false);
    };
    let data = input.up_to(blocks, BLOCKS * BLOCK_BYTES)?;
    // The highest bit of a step is never set.
    Ok(data.iter().step_by(BLOCK_BYTES).all(|&step| step < 0x80) && data.iter().any(|&byte| byte != 0))
}
