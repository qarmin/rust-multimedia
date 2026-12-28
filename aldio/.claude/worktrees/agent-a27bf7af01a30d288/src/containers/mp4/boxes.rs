//! The boxes of ISO/IEC 14496-12, called atoms in QuickTime.

use std::ops::Range;

use crate::{
    bytes::ByteReader,
    error::{Error, Result},
    input::Input,
    media::Endian,
};

pub(super) type Kind = [u8; 4];

#[derive(Debug, Clone)]
pub(super) struct BoxPlace {
    pub(super) kind: Kind,
    pub(super) start: u64,
    /// Behind the header, up to the end of what is there.
    pub(super) body: Range<u64>,
    /// Bytes that the box should have more.
    pub(super) missing: u64,
}

const HEADER_BYTES: u64 = 8;
const LONG_HEADER_BYTES: u64 = 16;
/// Far more than any box has.
const MAX_CHILDREN: usize = 1 << 16;

impl BoxPlace {
    /// The whole body; only for boxes that are needed at once.
    pub(super) fn read<'i>(&self, input: &'i mut Input<'_>, what: &'static str) -> Result<ByteReader<'i>> {
        let len = usize::try_from(self.body.end - self.body.start).unwrap_or(usize::MAX);
        let data = input.exactly(self.body.start, len, what)?;
        Ok(ByteReader::new(data, self.body.start, Endian::Big, what))
    }
}

/// Reads the header at the start of `place`, `None` when nothing is left. Rests that are too short for a header are padding.
pub(super) fn first(input: &mut Input<'_>, place: Range<u64>) -> Result<Option<BoxPlace>> {
    let left = place.end.saturating_sub(place.start);
    if left < HEADER_BYTES {
        return Ok(None);
    }
    let header = input.up_to(place.start, LONG_HEADER_BYTES as usize)?;
    let mut reader = ByteReader::new(header, place.start, Endian::Big, "the header of a box");
    let size = reader.u32()?;
    let kind = reader.array()?;
    let (header_bytes, size) = match size {
        0 => (HEADER_BYTES, left),
        1 => (LONG_HEADER_BYTES, reader.u64()?),
        size => (HEADER_BYTES, u64::from(size)),
    };
    if size < header_bytes {
        return Err(Error::damaged("the size of a box is wrong", place.start));
    }
    let end = place.start.saturating_add(size);
    let start = (place.start + header_bytes).min(place.end);
    Ok(Some(BoxPlace {
        kind,
        start: place.start,
        body: start..end.min(place.end).max(start),
        missing: end.saturating_sub(place.end),
    }))
}

/// All boxes in a place, up to the first one that is broken.
pub(super) fn all(input: &mut Input<'_>, mut place: Range<u64>) -> Result<Vec<BoxPlace>> {
    let mut boxes = Vec::new();
    while boxes.len() < MAX_CHILDREN {
        match first(input, place.clone()) {
            Ok(Some(found)) => {
                place.start = found.body.end;
                boxes.push(found);
            }
            Ok(None) => break,
            Err(error) if error.is_damage() => break,
            Err(error) => return Err(error),
        }
    }
    Ok(boxes)
}

/// Follows a path of boxes from the outside to the inside and returns the first one at its end.
pub(super) fn find(input: &mut Input<'_>, place: &Range<u64>, path: &[Kind]) -> Result<Option<BoxPlace>> {
    let mut place = place.clone();
    let mut found = None;
    for kind in path {
        let Some(next) = all(input, place)?.into_iter().find(|part| part.kind == *kind) else {
            return Ok(None);
        };
        place = next.body.clone();
        found = Some(next);
    }
    Ok(found)
}
