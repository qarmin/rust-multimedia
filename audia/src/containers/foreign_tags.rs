//! Tags that stand in front of or behind the sound without belonging to its format.

use super::leading_tags::LeadingTags;
use crate::{error::Result, input::Input};

pub(super) const ID3V2_HEADER_BYTES: usize = 10;
pub(super) const ID3V2_FOOTER_FLAG: u8 = 0x10;
const ID3V1_BYTES: usize = 128;
const APE_FOOTER_BYTES: usize = 32;
const EXTENDED_ID3V1_BYTES: u64 = 227;
const LYRICS_START: &[u8] = b"LYRICSBEGIN";
/// Of version 2 and version 1.
const LYRICS_ENDS: [&[u8]; 2] = [b"LYRICS200", b"LYRICSEND"];
const LYRICS_END_BYTES: usize = 9;
const LYRICS_SIZE_BYTES: u64 = 6;
/// Of version 1, which tells no size.
const LONGEST_LYRICS: usize = 5100 + 20;
const APE_HEADER_FLAG: u32 = 1 << 31;

/// Length of the ID3v2 tag at the start of `data`.
pub(crate) fn id3v2_bytes(data: &[u8]) -> Option<u64> {
    let &[b'I', b'D', b'3', major, revision, flags, s3, s2, s1, s0] = data.first_chunk::<ID3V2_HEADER_BYTES>()? else {
        return None;
    };
    let size = [s3, s2, s1, s0];
    if major == u8::MAX || revision == u8::MAX || size.iter().any(|&byte| byte >= 0x80) {
        return None;
    }
    let body = size.iter().fold(0, |size, &byte| size << 7 | u64::from(byte));
    let footer = if flags & ID3V2_FOOTER_FLAG == 0 {
        0
    } else {
        ID3V2_HEADER_BYTES
    };
    Some(body + (ID3V2_HEADER_BYTES + footer) as u64)
}

/// Length of the ID3v2 tag that ends at a place, which only one with a footer tells. It is never longer than what is in front of the place.
#[cfg(any(
    feature = "aac",
    feature = "ac3",
    feature = "ape",
    feature = "dts",
    feature = "flac",
    feature = "mp3",
    feature = "musepack",
    feature = "ogg",
    feature = "sbc",
    feature = "truehd",
    feature = "tags",
    feature = "tta",
    feature = "wavpack"
))]
pub(crate) fn id3v2_bytes_before(input: &mut Input<'_>, end: u64) -> Result<Option<u64>> {
    let Some(start) = end.checked_sub(ID3V2_HEADER_BYTES as u64) else {
        return Ok(None);
    };
    let footer = input.up_to(start, ID3V2_HEADER_BYTES)?;
    let Some(fields) = footer.strip_prefix(b"3DI") else {
        return Ok(None);
    };
    // But for the letters it is the same as the header.
    let header = [b"ID3", fields].concat();
    let place = id3v2_bytes(&header).and_then(|bytes| Some((bytes, end.checked_sub(bytes)?)));
    let Some((bytes, start)) = place else {
        return Ok(None);
    };
    let is_there = input.up_to(start, ID3V2_HEADER_BYTES)? == header;
    Ok(is_there.then_some(bytes))
}

/// Offset of the first byte behind the ID3v2 tags at the start of the source.
pub(crate) fn skip_leading(input: &mut Input<'_>) -> Result<u64> {
    Ok(LeadingTags::read(input)?.end)
}

/// Length of the tag that starts at `offset`. Files that were put together from several ones have tags between them.
#[cfg(any(
    feature = "aac",
    feature = "ac3",
    feature = "dts",
    feature = "mp3",
    feature = "sbc",
    feature = "truehd"
))]
pub(super) fn length_at(input: &mut Input<'_>, offset: u64) -> Result<Option<u64>> {
    let start = input.up_to(offset, LONGEST_LYRICS)?;
    if let Some(bytes) = id3v2_bytes(start) {
        return Ok(Some(bytes));
    }
    if start.starts_with(b"TAG") {
        return Ok(Some(ID3V1_BYTES as u64));
    }
    if start.starts_with(LYRICS_START) {
        let end = start
            .windows(LYRICS_END_BYTES)
            .position(|bytes| LYRICS_ENDS.contains(&bytes));
        return Ok(end.map(|end| (end + LYRICS_END_BYTES) as u64));
    }
    // The size in the header is that of the items and the footer.
    let ape = start
        .first_chunk::<APE_FOOTER_BYTES>()
        .and_then(|header| ape_bytes(header));
    Ok(ape)
}

/// Whether the last 128 bytes, from `start` on, are ID3v1. The header of a short tag of APEv2 can have its letters `TAG` right there.
#[cfg(any(
    feature = "aac",
    feature = "ac3",
    feature = "ape",
    feature = "dts",
    feature = "flac",
    feature = "mp3",
    feature = "musepack",
    feature = "ogg",
    feature = "sbc",
    feature = "truehd",
    feature = "tags",
    feature = "tta",
    feature = "wavpack"
))]
pub(crate) fn is_id3v1(input: &mut Input<'_>, start: u64) -> Result<bool> {
    const APE_MAGIC: &[u8] = b"APETAGEX";
    const BEFORE: u64 = 3;
    let is_ape = match start.checked_sub(BEFORE) {
        Some(before) => input.up_to(before, APE_MAGIC.len())? == APE_MAGIC,
        None => false,
    };
    Ok(!is_ape && input.up_to(start, BEFORE as usize)? == b"TAG")
}

/// Offset of the first byte of what stands behind the sound: the end of a form, ID3v1, Lyrics3 and APEv2; the size of the source without any, and that of a stream whose end is not known.
#[cfg(any(
    feature = "aac",
    feature = "ac3",
    feature = "ape",
    feature = "dts",
    feature = "flac",
    feature = "mp3",
    feature = "musepack",
    feature = "ogg",
    feature = "sbc",
    feature = "truehd",
    feature = "tta",
    feature = "wavpack"
))]
pub(crate) fn trailing_start(input: &mut Input<'_>) -> Result<u64> {
    let mut end = input.size();
    if input.is_endless() {
        return Ok(end);
    }
    end -= form_end_bytes(input, end)?;
    if let Some(start) = end.checked_sub(ID3V1_BYTES as u64)
        && is_id3v1(input, start)?
    {
        end = start;
    }
    if let Some(bytes) = id3v2_bytes_before(input, end)? {
        end -= bytes;
    }
    if let Some(start) = end.checked_sub(EXTENDED_ID3V1_BYTES)
        && input.up_to(start, 4)? == b"TAG+"
    {
        end = start;
    }
    if let Some(start) = end.checked_sub(LYRICS_SIZE_BYTES + LYRICS_END_BYTES as u64) {
        let footer = input.up_to(start, LYRICS_SIZE_BYTES as usize + LYRICS_END_BYTES)?;
        end = lyrics_bytes(footer)
            .and_then(|bytes| end.checked_sub(bytes))
            .unwrap_or(end);
    }
    if let Some(start) = end.checked_sub(APE_FOOTER_BYTES as u64)
        && let Some(bytes) = ape_bytes(input.up_to(start, APE_FOOTER_BYTES)?)
    {
        end = end.checked_sub(bytes).unwrap_or(end);
    }
    if let Some(bytes) = id3v2_bytes_before(input, end)? {
        end -= bytes;
    }
    Ok(end)
}

/// Length of the line that ends a form with an uploaded file (`multipart/form-data`), which some servers saved with it.
#[cfg(any(
    feature = "aac",
    feature = "ac3",
    feature = "ape",
    feature = "dts",
    feature = "flac",
    feature = "mp3",
    feature = "musepack",
    feature = "ogg",
    feature = "sbc",
    feature = "truehd",
    feature = "tta",
    feature = "wavpack"
))]
fn form_end_bytes(input: &mut Input<'_>, end: u64) -> Result<u64> {
    /// Boundaries have up to 70 characters.
    const LONGEST: usize = 80;
    const LINE_START: &[u8] = b"\r\n--";
    let start = end.saturating_sub(LONGEST as u64);
    let data = input.up_to(start, LONGEST)?;
    let line = data.strip_suffix(b"--\r\n").and_then(|data| {
        Some(
            data.split_at(data.windows(LINE_START.len()).rposition(|bytes| bytes == LINE_START)?)
                .1,
        )
    });
    let boundary = line.and_then(|line| line.strip_prefix(LINE_START)).unwrap_or_default();
    let is_boundary = !boundary.is_empty() && boundary.iter().all(u8::is_ascii_graphic);
    Ok(if is_boundary {
        (LINE_START.len() + boundary.len() + b"--\r\n".len()) as u64
    } else {
        0
    })
}

/// Length of the Lyrics3 tag of version 2 that ends with `footer`: its size in digits, then a marker.
#[cfg(any(
    feature = "aac",
    feature = "ac3",
    feature = "ape",
    feature = "dts",
    feature = "flac",
    feature = "mp3",
    feature = "musepack",
    feature = "ogg",
    feature = "sbc",
    feature = "truehd",
    feature = "tta",
    feature = "wavpack"
))]
fn lyrics_bytes(footer: &[u8]) -> Option<u64> {
    let digits = footer.strip_suffix(LYRICS_ENDS[0])?;
    let size: u64 = core::str::from_utf8(digits).ok()?.parse().ok()?;
    Some(size + footer.len() as u64)
}

/// Length of the APE tag that ends at a place.
#[cfg(feature = "tags")]
pub(crate) fn ape_bytes_before(input: &mut Input<'_>, end: u64) -> Result<Option<u64>> {
    let Some(start) = end.checked_sub(APE_FOOTER_BYTES as u64) else {
        return Ok(None);
    };
    Ok(ape_bytes(input.up_to(start, APE_FOOTER_BYTES)?))
}

/// Length of the APE tag that ends with `footer`.
fn ape_bytes(footer: &[u8]) -> Option<u64> {
    let rest = footer.strip_prefix(b"APETAGEX")?;
    let field = |index: usize| {
        let bytes = rest.as_chunks::<4>().0.get(index)?;
        Some(u32::from_le_bytes(*bytes))
    };
    let (size, flags) = (field(1)?, field(3)?);
    // It counts the footer. A tag of no length would be met again and again.
    if (size as usize) < APE_FOOTER_BYTES {
        return None;
    }
    let header = if flags & APE_HEADER_FLAG == 0 {
        0
    } else {
        APE_FOOTER_BYTES
    };
    Some(u64::from(size) + header as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::Control;

    fn places(data: &[u8]) -> (u64, u64) {
        let mut input = Input::new(Box::new(data), Control::default());
        (skip_leading(&mut input).unwrap(), trailing_start(&mut input).unwrap())
    }

    #[test]
    fn finds_tags_at_both_ends() {
        let mut data = b"ID3\x04\0\0\0\0\x01\x02".to_vec();
        data.extend([0; 130]);
        data.extend(b"ID3\x04\0\x10\0\0\0\0");
        data.extend([0; 10]);
        data.extend(b"sound");
        data.extend(b"APETAGEX");
        data.extend([0; 24 + 3]);
        data.extend(b"APETAGEX\xd0\x07\0\0\x23\0\0\0\0\0\0\0\0\0\0\x80\0\0\0\0\0\0\0\0");
        data.extend(b"LYRICSBEGINabcde000016LYRICS200");
        data.extend(b"TAG");
        data.extend([0; 125]);
        assert_eq!(places(&data), (160, 165));
    }

    #[test]
    fn finds_id3v2_behind_the_sound() {
        let mut data = b"sound".to_vec();
        data.extend(b"ID3\x04\0\x10\0\0\0\x04");
        data.extend([0; 4]);
        data.extend(b"3DI\x04\0\x10\0\0\0\x04");
        assert_eq!(places(&data), (0, 5));
        data.extend(b"TAG");
        data.extend([0; 125]);
        assert_eq!(places(&data), (0, 5));
        data[5] = b'i';
        assert_eq!(places(&data), (0, 29));
    }

    #[test]
    fn finds_the_end_of_a_form() {
        let mut data = b"sound\r\n".to_vec();
        data.extend(b"------------------------------e54f32ed49cb--\r\n");
        assert_eq!(places(&data), (0, 5));
        data[20] = 0;
        assert_eq!(places(&data), (0, data.len() as u64));
    }

    #[test]
    fn ignores_what_only_looks_like_a_tag() {
        assert_eq!(places(b"ID3\x04\0\0\0\0\x80\0sound"), (0, 15));
        assert_eq!(
            places(b"APETAGEX\xd0\x07\0\0\xff\xff\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0"),
            (0, 32)
        );
        assert_eq!(places(b""), (0, 0));
    }
}
