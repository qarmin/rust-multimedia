//! The indexes of AVI: one at the end of the file, or one for each stream in every part of a long file.

use alloc::vec::Vec;

use super::walk::{SEARCH_BYTES, is_of_stream};
use crate::{
    containers::riff::{Chunk, ChunkId},
    error::Result,
    input::Input,
};

const ENTRY_BYTES: usize = 16;
pub(super) const HEADER_BYTES: u64 = 8;

/// A chunk as the index lists it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Entry {
    pub(super) id: ChunkId,
    /// Counted from the list or from the start of the file.
    pub(super) place: u64,
    pub(super) size: u64,
}

/// All entries of streams. Empty when the index cannot be trusted.
fn read_entries(input: &mut Input<'_>, index: Chunk) -> Result<Vec<Entry>> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut offset = index.start;
    while offset < index.end() {
        let len = (index.end() - offset).min(SEARCH_BYTES as u64) as usize;
        for entry in input.up_to(offset, len)?.as_chunks::<ENTRY_BYTES>().0 {
            let [id, _, place, size] = entry.as_chunks::<4>().0 else {
                continue;
            };
            if !is_of_stream(*id) {
                continue;
            }
            let [place, size] = [place, size].map(|field| u64::from(u32::from_le_bytes(*field)));
            if entries
                .last()
                .is_some_and(|last| place < last.place + last.size + HEADER_BYTES)
            {
                return Ok(Vec::new());
            }
            entries.push(Entry { id: *id, place, size });
        }
        offset += len as u64;
    }
    Ok(entries)
}

/// The entries of one stream from the indexes of all parts.
fn read_part_entries(input: &mut Input<'_>, indexes: &[Chunk], id: ChunkId) -> Result<Vec<Entry>> {
    /// How many words an entry has, two bytes that tell the kind of index, the number of entries, the name of the chunks, the place that the entries count from and an unused word.
    const LEAD_BYTES: usize = 24;
    const COUNT: usize = 4;
    const NAME: usize = 8;
    const BASE: usize = 12;
    const PLACE_BYTES: usize = 8;
    /// Of entries with two words that lead to chunks.
    const KIND: [u8; 4] = [2, 0, 0, 1];
    /// Set for chunks that a player cannot begin with.
    const NO_KEY: u32 = 1 << 31;
    let mut entries: Vec<Entry> = Vec::new();
    for index in indexes {
        let lead = input.up_to(index.start, LEAD_BYTES)?;
        let field = |place: usize| lead.get(place..)?.first_chunk().copied();
        let (Some(KIND), Some(count), Some(name)) = (field(0), field(COUNT), field(NAME)) else {
            continue;
        };
        let base = lead.get(BASE..).and_then(<[u8]>::first_chunk::<PLACE_BYTES>);
        let Some(base) = base.filter(|_| name == id) else {
            continue;
        };
        let base = u64::from_le_bytes(*base);
        let told = u64::from(u32::from_le_bytes(count)) * PLACE_BYTES as u64;
        let mut offset = index.start + LEAD_BYTES as u64;
        let end = index.end().min(offset + told);
        while offset < end {
            let len = (end - offset).min(SEARCH_BYTES as u64) as usize;
            for &[place, size] in input.up_to(offset, len)?.as_chunks::<4>().0.as_chunks::<2>().0 {
                // It leads to the body of the chunk.
                let place = base.checked_add(u32::from_le_bytes(place).into());
                let place = place.and_then(|place| place.checked_sub(HEADER_BYTES));
                let Some(place) = place.filter(|&place| place < i64::MAX as u64 / 2) else {
                    return Ok(Vec::new());
                };
                let size = u64::from(u32::from_le_bytes(size) & !NO_KEY);
                entries.push(Entry { id, place, size });
            }
            offset += len as u64;
        }
    }
    let is_behind = |pair: &[Entry; 2]| pair[0].place.saturating_add(pair[0].size + HEADER_BYTES) <= pair[1].place;
    if !entries.array_windows().all(is_behind) {
        entries.clear();
    }
    Ok(entries)
}

/// What the indexes of a file list for one stream, and where the part of the file ends that they describe.
pub(super) fn entries_of(
    input: &mut Input<'_>,
    (index, part_indexes): (Option<Chunk>, &[Chunk]),
    id: ChunkId,
) -> Result<(Vec<Entry>, u64)> {
    let mut entries = match index {
        Some(index) => read_entries(input, index)?,
        None => Vec::new(),
    };
    entries.retain(|entry| entry.id == id);
    let of_parts = read_part_entries(input, part_indexes, id)?;
    // Behind the first gigabyte there are only those of parts.
    Ok(match index {
        Some(index) if entries.len() >= of_parts.len() => (entries, index.start),
        _ => (of_parts, u64::MAX),
    })
}
