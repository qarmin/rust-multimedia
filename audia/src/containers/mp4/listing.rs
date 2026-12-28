//! The tables of a new file that tell where its packets are and how long.

use alloc::vec::Vec;

use super::writer::{Layout, boxed, words};
use crate::{control::Cancel, error::Result};

/// Pieces that lie together are told apart from the next ones after this many.
const CHUNK_PLACES: u32 = 32;
const CHUNK_BYTES: u32 = 1 << 14;

/// Like [`words`] for lists with an entry for every packet.
fn many_words(cancel: &Cancel, words: impl Iterator<Item = u32>) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(words.size_hint().0 * size_of::<u32>());
    for (index, word) in words.enumerate() {
        cancel.check_step(index)?;
        out.extend(word.to_be_bytes());
    }
    Ok(out)
}

/// Makes `stco`, or `co64` when it has to be.
pub(super) fn place_box(places: impl Iterator<Item = u64>, cancel: &Cancel) -> Result<Vec<u8>> {
    let mut long = Vec::new();
    let mut furthest = 0;
    for (index, place) in places.enumerate() {
        cancel.check_step(index)?;
        long.push(place);
        furthest = place.max(furthest);
    }
    let count = words([0, long.len() as u32]);
    if u32::try_from(furthest).is_ok() {
        let short = many_words(cancel, long.iter().map(|&place| place as u32))?;
        return Ok(boxed(*b"stco", &[&count, &short]));
    }
    let halves = long.iter().flat_map(|&place| [(place >> 32) as u32, place as u32]);
    Ok(boxed(*b"co64", &[&count, &many_words(cancel, halves)?]))
}

/// The tables `stts`, `stsc`, `stsz` and `stco`.
pub(super) fn sample_tables(layout: &Layout, cancel: &Cancel) -> Result<Vec<u8>> {
    let mut durations: Vec<[u32; 2]> = Vec::new();
    // First chunk and samples of each, for chunks that differ from the one before.
    let mut groups: Vec<[u32; 3]> = Vec::new();
    let mut chunks = Vec::new();
    let mut add_chunk = |offset: u64, samples: u32| {
        chunks.push(offset);
        if groups.last().is_none_or(|&[_, last, _]| last != samples) {
            groups.push([chunks.len() as u32, samples, 1]);
        }
    };
    let sizes = match layout {
        Layout::Places(places) => {
            let mut chunk: Option<(u64, u32)> = None;
            let mut end = 0;
            for (index, place) in places.iter().enumerate() {
                cancel.check_step(index)?;
                match durations.last_mut() {
                    Some([count, duration]) if *duration == place.duration => *count += 1,
                    _ => durations.push([1, place.duration]),
                }
                match &mut chunk {
                    Some((_, count)) if place.offset == end && *count < CHUNK_PLACES => *count += 1,
                    _ => {
                        if let Some((offset, count)) = chunk.replace((place.offset, 1)) {
                            add_chunk(offset, count);
                        }
                    }
                }
                end = place.offset + u64::from(place.bytes);
            }
            if let Some((offset, count)) = chunk {
                add_chunk(offset, count);
            }
            let start = [0, 0, places.len() as u32];
            let sizes = places.iter().map(|place| place.bytes);
            many_words(cancel, start.into_iter().chain(sizes))?
        }
        Layout::Blocks(blocks) => {
            let together = (CHUNK_BYTES / blocks.bytes.max(1)).max(1);
            let mut left = blocks.count;
            let mut chunk_count = 0;
            let mut offset = blocks.offset;
            while left > 0 {
                cancel.check_step(chunk_count)?;
                chunk_count += 1;
                let count = left.min(u64::from(together));
                add_chunk(offset, count as u32 * blocks.samples);
                offset += count * u64::from(blocks.bytes);
                left -= count;
            }
            let samples = u32::try_from(layout.samples()).unwrap_or(u32::MAX);
            durations.push([samples, blocks.sample_duration]);
            words([0, blocks.sample_bytes, samples])
        }
    };
    let durations_count = durations.len() as u32;
    let groups_count = groups.len() as u32;
    let tables = [
        boxed(
            *b"stts",
            &[
                &words([0, durations_count]),
                &many_words(cancel, durations.into_iter().flatten())?,
            ],
        ),
        boxed(
            *b"stsc",
            &[
                &words([0, groups_count]),
                &many_words(cancel, groups.into_iter().flatten())?,
            ],
        ),
        boxed(*b"stsz", &[&sizes]),
        place_box(chunks.into_iter(), cancel)?,
    ];
    Ok(tables.concat())
}
