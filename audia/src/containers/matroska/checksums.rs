//! Checksums that lie in front of what they cover.

use alloc::vec::Vec;
use core::ops::Range;

#[cfg(feature = "repair")]
use super::ids::{CLUSTER, SEGMENT};
use super::{ebml::Element, ids::CHECKSUM};
use crate::{error::Result, input::Input};

const CHECKSUM_BYTES: u64 = 4;

/// Computes the checksum of a part of the file in the form in which it is written.
pub(crate) fn compute(input: &mut Input<'_>, mut part: Range<u64>) -> Result<[u8; 4]> {
    const PIECE_BYTES: u64 = 1 << 16;
    let mut checksum = crc32fast::Hasher::new();
    while part.start < part.end {
        let len = (part.end - part.start).min(PIECE_BYTES);
        checksum.update(input.exactly(part.start, len as usize, "an element with a checksum")?);
        part.start += len;
    }
    Ok(checksum.finalize().to_le_bytes())
}

/// The checksum that is the first part of an element, and the place of what it covers.
pub(super) fn told(input: &mut Input<'_>, element: Element, end: u64) -> Result<Option<([u8; 4], Range<u64>)>> {
    let first = match Element::read(input, element.body..end) {
        Ok(first) => first.filter(|first| first.id == CHECKSUM && first.size == Some(CHECKSUM_BYTES)),
        Err(error) if error.is_damage() => None,
        Err(error) => return Err(error),
    };
    let Some(first) = first.filter(|first| first.body + CHECKSUM_BYTES <= end) else {
        return Ok(None);
    };
    let told = first.bytes(input)?.first_chunk().copied();
    Ok(told.map(|told| (told, first.body + CHECKSUM_BYTES..end)))
}

/// `None` when an element has no checksum.
pub(super) fn is_right(input: &mut Input<'_>, element: Element, end: u64) -> Result<Option<bool>> {
    let Some((told, covers)) = told(input, element, end)? else {
        return Ok(None);
    };
    Ok(Some(compute(input, covers)? == told))
}

/// Places of all checksums of a file and what they cover, up to the first element that makes no sense.
#[cfg(feature = "repair")]
pub(crate) fn places(input: &mut Input<'_>, start: u64) -> Result<Vec<(u64, Range<u64>)>> {
    let size = input.size();
    let mut found = Vec::new();
    let mut position = start;
    while position < size {
        input.control().cancel.check()?;
        let element = match Element::read(input, position..size) {
            Ok(Some(element)) => element,
            Err(error) if !error.is_damage() => return Err(error),
            _ => break,
        };
        if element.id == SEGMENT {
            position = element.body;
            continue;
        }
        let Some(end) = element.end().filter(|&end| end <= size && end > position) else {
            break;
        };
        position = end;
        if let Some((told, covers)) = told(input, element, end)? {
            found.push((covers.start - told.len() as u64, covers));
        }
    }
    Ok(found)
}

/// What a repair that moves nothing may touch.
#[cfg(feature = "repair")]
#[derive(Debug, Default)]
pub(crate) struct Clusters {
    pub(crate) places: Vec<Range<u64>>,
    /// Place of the four bytes of a checksum, the lowest one first, and what it covers.
    pub(crate) checksums: Vec<(u64, Range<u64>)>,
    /// Whether the elements beside each other fill the segment and those that are no clusters have right checksums.
    pub(crate) are_all: bool,
}

#[cfg(feature = "repair")]
impl Clusters {
    pub(crate) fn find(input: &mut Input<'_>, start: u64) -> Result<Self> {
        let size = input.size();
        let mut found = Self::default();
        let mut position = start;
        let mut segment_end = None;
        while position < size {
            input.control().cancel.check()?;
            let element = match Element::read(input, position..size) {
                Ok(Some(element)) => element,
                Ok(None) => break,
                Err(error) if error.is_damage() => return Ok(found),
                Err(error) => return Err(error),
            };
            if element.id == SEGMENT {
                position = element.body;
                segment_end = element.end();
                continue;
            }
            if segment_end == Some(position) {
                // Something else follows, unless the segment is too short.
                found.are_all = element.id != CLUSTER;
                return Ok(found);
            }
            let Some(end) = element.end().filter(|&end| end <= size) else {
                return Ok(found);
            };
            position = end;
            if element.id == CLUSTER {
                found.places.push(element.body..end);
                if let Some((told, covers)) = told(input, element, end)? {
                    found.checksums.push((covers.start - told.len() as u64, covers));
                }
            } else if is_right(input, element, end)? == Some(false) {
                return Ok(found);
            }
        }
        found.are_all = segment_end.is_none_or(|end| end == position);
        Ok(found)
    }
}
