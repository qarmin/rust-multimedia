use super::{Patches, in_checksum, wrong_byte};
use crate::{
    containers::ogg::page::{self, CHECKSUM, HEADER_BYTES, MARKER, MAX_BYTES, MAX_SEGMENTS},
    control::Cancel,
    error::Result,
    input::Input,
};

/// Pages to be looked at, because each one takes some milliseconds.
const MOST_PAGES: usize = 200;
const SEGMENT_COUNT: usize = HEADER_BYTES - 1;

pub(super) fn find(input: &mut Input<'_>, start: u64) -> Result<Patches> {
    let mut patches = Patches::new();
    let mut offset = start;
    let mut tried = 0;
    let size = input.size();
    while offset < size && tried < MOST_PAGES {
        input.control().report(offset, size);
        if let Some(page) = page::read(input, offset)? {
            offset = page.end();
            continue;
        }
        tried += 1;
        let cancel = input.control().cancel.clone();
        let data = input.up_to(offset, MAX_BYTES + MARKER.len())?;
        if let Some((place, byte, bytes)) = mend(data, &cancel)? {
            patches.insert(offset + place as u64, byte);
            offset += bytes as u64;
            continue;
        }
        let Some(next) = next_marker(input, offset + 1)? else {
            break;
        };
        offset = next;
    }
    Ok(patches)
}

fn next_marker(input: &mut Input<'_>, mut offset: u64) -> Result<Option<u64>> {
    const PART_BYTES: usize = 1 << 16;
    loop {
        let data = input.up_to(offset, PART_BYTES)?;
        if let Some(place) = memchr::memmem::find(data, MARKER) {
            return Ok(Some(offset + place as u64));
        }
        if data.len() < PART_BYTES {
            return Ok(None);
        }
        offset += (data.len() - (MARKER.len() - 1)) as u64;
    }
}

/// The place and the right value of the wrong byte in the page at the start of `data`, and the length of the page.
fn mend(data: &[u8], cancel: &Cancel) -> Result<Option<(usize, u8, usize)>> {
    if let Some(bytes) = page_bytes(data)
        && let Some(page) = data.get(..bytes)
        && let Some((place, byte)) = mend_body(page)
    {
        return Ok(Some((place, byte, bytes)));
    }
    // A wrong marker or length moves the end of the page, so it is guessed.
    let mut header = data.to_vec();
    header.truncate(HEADER_BYTES + MAX_SEGMENTS);
    let is_marked = header.starts_with(MARKER);
    let places = if is_marked {
        SEGMENT_COUNT..header.len()
    } else {
        0..MARKER.len()
    };
    for place in places {
        cancel.check()?;
        let Some(&old) = header.get(place) else { break };
        let is_right = |header: &[u8], byte: u8| {
            let bytes = page_bytes(header).filter(|&bytes| place < bytes)?;
            let behind = data.get(bytes..)?;
            let is_page = behind.is_empty() || behind.starts_with(MARKER);
            (is_page && is_right(data.get(..bytes)?, place, byte)).then_some((place, byte, bytes))
        };
        // All values of the few bytes, but only single wrong bits of the many lengths.
        let is_any = place <= SEGMENT_COUNT;
        for wrong in (1..=u8::MAX).filter(|wrong| is_any || wrong.is_power_of_two()) {
            if let Some(byte) = header.get_mut(place) {
                *byte = old ^ wrong;
            }
            if let Some(found) = is_right(&header, old ^ wrong) {
                return Ok(Some(found));
            }
        }
        if let Some(byte) = header.get_mut(place) {
            *byte = old;
        }
    }
    Ok(None)
}

/// Length of the page that a header tells.
fn page_bytes(header: &[u8]) -> Option<usize> {
    let count = usize::from(*header.get(SEGMENT_COUNT).filter(|_| header.starts_with(MARKER))?);
    let segments = header.get(HEADER_BYTES..HEADER_BYTES + count)?;
    let body: usize = segments.iter().map(|&len| usize::from(len)).sum();
    Some(HEADER_BYTES + count + body)
}

fn is_right(page: &[u8], place: usize, byte: u8) -> bool {
    let mut page = page.to_vec();
    if let Some(old) = page.get_mut(place) {
        *old = byte;
    }
    difference(&page) == Some(0)
}

/// Between the checksum that a page has and the one it should have.
fn difference(page: &[u8]) -> Option<u32> {
    let (before, stored) = (page.get(..CHECKSUM.start)?, page.get(CHECKSUM)?);
    let crc = page::checksum(0, before);
    let crc = page::checksum(crc, &[0; CHECKSUM.end - CHECKSUM.start]);
    let crc = page::checksum(crc, page.get(CHECKSUM.end..)?);
    Some(crc ^ u32::from_le_bytes(*stored.first_chunk()?))
}

/// Finds a wrong byte that leaves the length of the page as it is.
fn mend_body(page: &[u8]) -> Option<(usize, u8)> {
    let difference = difference(page)?;
    let (place, wrong) = if let Some((place, wrong)) = in_checksum(difference) {
        (CHECKSUM.start + place, wrong)
    } else {
        let (distance, wrong) = wrong_byte(difference, page.len())?;
        (page.len() - 1 - distance, wrong)
    };
    let byte = page.get(place)? ^ wrong;
    let is_length = (SEGMENT_COUNT..HEADER_BYTES + usize::from(*page.get(SEGMENT_COUNT)?)).contains(&place);
    (!is_length && is_right(page, place, byte)).then_some((place, byte))
}
