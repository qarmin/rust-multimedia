//! Recognizes Matroska whose start is lost by the blocks that follow each other.

use alloc::vec::Vec;

use super::{
    block::{self, Block},
    ebml::Element,
    ids::{BLOCK, BLOCK_GROUP, CLUSTER, EBML, SIMPLE_BLOCK, TIMESTAMP, is_harmless},
};
use crate::{error::Result, input::Input};

/// Where the first whole block or cluster is looked for: longer than nearly every block, as one of them may be cut off.
const SEARCHED_BYTES: u64 = 1 << 20;
const PIECE_BYTES: u64 = 1 << 12;
/// Blocks that follow each other are no chance.
const CHAIN: usize = 8;
/// Enough when they end with the file.
const SHORT_CHAIN: usize = 3;
/// Files number their tracks from 1.
pub(super) const MOST_TRACKS: u64 = 32;
/// Many times what chance gives, so that no file keeps the search going for long.
const MOST_ELEMENTS: usize = 1 << 16;
const UNUSED_FLAGS: u8 = 0x70;

pub(super) fn try_read(input: &mut Input<'_>, position: u64) -> Result<Option<Element>> {
    let size = input.size();
    match Element::read(input, position..size) {
        Err(error) if error.is_damage() => Ok(None),
        result => result,
    }
}

/// The place of a block inside of `element` with its header.
pub(super) fn read_block(input: &mut Input<'_>, element: Element, end: u64) -> Result<Option<(u64, Block)>> {
    let inner = if element.id == BLOCK_GROUP {
        try_read(input, element.body)?.filter(|inner| inner.id == BLOCK)
    } else {
        Some(element)
    };
    let Some(place) = inner.map(|inner| inner.place(end)) else {
        return Ok(None);
    };
    let bytes = place.end - place.start;
    let start = input.up_to(place.start, bytes.min(block::MAX_HEADER_BYTES as u64) as usize)?;
    let block = Block::parse(start, bytes);
    let flags = block
        .as_ref()
        .and_then(|block| start.get(block.time_place + size_of::<i16>()));
    if flags.is_none_or(|flags| flags & UNUSED_FLAGS != 0) {
        return Ok(None);
    }
    Ok(block
        .filter(|block| (1..=MOST_TRACKS).contains(&block.track))
        .map(|block| (place.start, block)))
}

/// Whether enough whole blocks follow each other from here on.
fn is_chain(input: &mut Input<'_>, mut position: u64, elements_left: &mut usize) -> Result<bool> {
    let mut count = 0;
    let size = input.size();
    for _ in 0..2 * CHAIN {
        if count >= CHAIN || position == size {
            break;
        }
        let Some(left) = elements_left.checked_sub(1) else {
            return Ok(false);
        };
        *elements_left = left;
        let Some(element) = try_read(input, position)? else {
            return Ok(false);
        };
        if element.id == CLUSTER {
            position = element.body;
            continue;
        }
        let Some(end) = element.end().filter(|&end| end <= size) else {
            // The last block of a file that is cut at both ends.
            if !matches!(element.id, SIMPLE_BLOCK | BLOCK_GROUP) {
                return Ok(false);
            }
            break;
        };
        match element.id {
            SIMPLE_BLOCK | BLOCK_GROUP if read_block(input, element, end)?.is_some() => count += 1,
            id if id == TIMESTAMP || is_harmless(id) => {}
            _ => return Ok(false),
        }
        position = end;
    }
    Ok(count >= SHORT_CHAIN)
}

/// The first cluster or block with others behind it.
pub(crate) fn find_blocks(input: &mut Input<'_>, start: u64) -> Result<Option<u64>> {
    let end = input.size().min(start.saturating_add(SEARCHED_BYTES));
    let mut position = start;
    let mut elements_left = MOST_ELEMENTS;
    while position < end {
        let piece = PIECE_BYTES.min(end - position);
        let marker = CLUSTER.to_be_bytes();
        let data = input.up_to(position, piece as usize + marker.len())?;
        let is_start = |rest: &[u8]| match rest.first() {
            Some(&first) if [SIMPLE_BLOCK, BLOCK_GROUP].contains(&u32::from(first)) => true,
            _ => rest.starts_with(&marker),
        };
        let places = (0..data.len().min(piece as usize)).filter(|&place| data.get(place..).is_some_and(is_start));
        let places: Vec<_> = places.map(|place| position + place as u64).collect();
        for place in places {
            if is_chain(input, place, &mut elements_left)? {
                return Ok(Some(place));
            }
        }
        if elements_left == 0 {
            break;
        }
        position += piece;
    }
    Ok(None)
}

/// Whether this is Matroska that begins in the middle. A whole file behind something else, as in an archive, is none.
pub(crate) fn is_headless(input: &mut Input<'_>, start: u64) -> Result<bool> {
    let Some(first) = find_blocks(input, start)? else {
        return Ok(false);
    };
    let before = input.up_to(start, (first - start) as usize)?;
    Ok(memchr::memmem::find(before, &EBML.to_be_bytes()).is_none())
}
