//! Correcting damaged fields in front of the first cluster, by what the rest of them tells.
//!
//! A byte is changed only when that leaves fewer contradictions than before and no other byte does it as well.

mod grammar;
#[cfg(test)]
#[cfg(feature = "repair")]
mod tests;
mod walk;

use std::{cmp::Reverse, mem};

use walk::{Patch, Walk};

use super::{
    block::Block,
    element::{Element, id, is_top_level, read_size},
};
use crate::{Cancel, search::occurrences};

/// Whether an element may lie in another one. True where nothing is known about the content of that.
#[cfg(feature = "rewrite")]
pub(super) fn belongs(element: u32, parent: u32) -> bool {
    grammar::children(Some(parent)).is_none_or(|legal| legal.iter().any(|&(id, _)| id == element))
}

/// Damaged bytes looked for in one file.
const MOST_PATCHES: usize = 16;
/// Places in front of a contradiction where its reason is looked for.
const REACH: usize = 96;
/// Bytes in front of the first cluster; with more, a file has no description that could be corrected here.
const LONGEST: usize = 16 << 20;
/// Blocks looked at for the numbers of the tracks.
const MOST_BLOCKS: usize = 200;
const MAX_SIZE_BYTES: usize = 8;

/// How good a correction is. The least is the best.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    problems: usize,
    verified: Reverse<usize>,
    odd: usize,
    /// A name that hides the content of an element also hides what is wrong there.
    places: Reverse<usize>,
    is_only_structure: bool,
    changed_bits: u32,
}

/// All bytes in front of the first cluster, corrected.
#[derive(Debug)]
pub(crate) struct MendedHead {
    #[cfg_attr(not(feature = "repair"), expect(dead_code, reason = "only a repair reads it"))]
    pub(super) bytes: Vec<u8>,
    /// Where the first cluster begins in the file and its time, when the file does not tell it.
    #[cfg(feature = "repair")]
    pub(super) first_block: Option<(usize, i64)>,
    /// What was wrong, and where.
    pub(super) damage: Vec<(&'static str, usize)>,
}

/// `None` when nothing is wrong, or nothing that could be corrected.
pub(super) fn mend(data: &[u8], cancel: &Cancel) -> Option<MendedHead> {
    let magic = id::EBML.to_be_bytes();
    let right = magic.iter().zip(data).filter(|(right, found)| right == found);
    if right.count() + 1 < magic.len() {
        return None;
    }
    let as_written = Walk::new(data, data.len());
    let first_cluster = as_written.cluster.filter(|_| as_written.problems == 0);
    let end = first_cluster.or_else(|| {
        let start = data.get(..LONGEST).unwrap_or(data);
        occurrences(start, 0, &id::CLUSTER.to_be_bytes(), cancel).find(|&offset| is_cluster(data, offset))
    })?;
    let mut damage = Vec::new();
    let mut bytes = Vec::new();
    if as_written.problems > 0 {
        bytes = data.get(..end)?.to_vec();
        while damage.len() < MOST_PATCHES && !cancel.is_cancelled() {
            let Some((what, patch)) = next_patch(&mut bytes) else {
                break;
            };
            *bytes.get_mut(patch.offset)? = patch.value;
            damage.push((what, patch.offset));
        }
    }
    let walk = if bytes.is_empty() {
        as_written
    } else {
        Walk::new(&bytes, bytes.len())
    };
    // one whose own name was damaged was found later than the others
    let end = walk.cluster.unwrap_or(end);
    let segment = walk.segment?;
    let ends_too_early = segment.end.is_some_and(|stated| is_inside(data, stated, end));
    let number = wrong_number(data, end, &walk);
    let codec = wrong_codec(data, end, &walk);
    if damage.is_empty() && !ends_too_early && number.is_none() && codec.is_none() {
        return None;
    }
    if bytes.is_empty() {
        data.get(..end)?.clone_into(&mut bytes);
    }
    bytes.truncate(end);
    if let Some(patch) = number {
        *bytes.get_mut(patch.offset)? = patch.value;
        damage.push(("number of a Matroska track", patch.offset));
    }
    if let Some(patch) = codec {
        *bytes.get_mut(patch.offset)? = patch.value;
        damage.push(("codec of a Matroska track", patch.offset));
    }
    if ends_too_early {
        forget_size(bytes.get_mut(segment.offset + size_of::<u32>()..segment.start)?);
        damage.push(("size of the Matroska segment", segment.offset));
    }
    Some(MendedHead {
        bytes,
        #[cfg(feature = "repair")]
        first_block: None,
        damage,
    })
}

/// What looks like the beginning of a cluster.
fn is_cluster(data: &[u8], offset: usize) -> bool {
    Element::read(data, offset)
        .and_then(|cluster| Element::read(data, cluster.start))
        .is_ok_and(|child| matches!(child.id, id::TIMESTAMP | id::CRC32 | id::VOID))
}

/// Whether the clusters from `first` on go across this place, which is told to be the end of all.
fn is_inside(data: &[u8], stated: usize, first: usize) -> bool {
    if stated >= data.len() || Element::read(data, stated).is_ok_and(|next| is_top_level(next.id)) {
        return false;
    }
    let mut position = first;
    while position < stated {
        let element = Element::read(data, position).ok();
        let Some(end) = element
            .filter(|found| is_top_level(found.id) || matches!(found.id, id::VOID | id::CRC32))
            .and_then(|found| found.end)
        else {
            return false;
        };
        position = end;
    }
    position > stated && position <= data.len()
}

/// Makes a size an unknown one.
fn forget_size(size: &mut [u8]) {
    let length = size.len();
    for (at, byte) in size.iter_mut().enumerate() {
        *byte = if at == 0 { 0xFF >> (length - 1) } else { 0xFF };
    }
}

/// The byte that is most likely wrong, with what it is right for.
fn next_patch(bytes: &mut [u8]) -> Option<(&'static str, Patch)> {
    let before = Walk::new(bytes, bytes.len());
    let (what, seen) = before.first?;
    let mut patches = before.patches;
    let told_by_values = patches.len();
    let reach = before.places.get(..seen).unwrap_or(&before.places);
    let skipped = reach.len().saturating_sub(REACH);
    for (index, place) in reach.iter().enumerate() {
        if index >= skipped || place.parent == Some(id::SEGMENT) {
            names(bytes, place, &mut patches);
            sizes(bytes, place, &mut patches);
        }
    }
    let mut best: Option<(Rank, Patch)> = None;
    let mut is_only_one = true;
    for (index, patch) in patches.into_iter().enumerate() {
        let byte = bytes.get_mut(patch.offset)?;
        let old = mem::replace(byte, patch.value);
        let walk = Walk::new(bytes, bytes.len());
        *bytes.get_mut(patch.offset)? = old;
        let rank = Rank {
            problems: walk.problems,
            verified: Reverse(walk.verified),
            odd: walk.odd,
            places: Reverse(walk.places.len()),
            is_only_structure: index >= told_by_values,
            changed_bits: (old ^ patch.value).count_ones(),
        };
        match &best {
            Some((_, known)) if *known == patch => {}
            Some((least, _)) if rank == *least => is_only_one = false,
            Some((least, _)) if rank > *least => {}
            _ => {
                best = Some((rank, patch));
                is_only_one = true;
            }
        }
    }
    let (rank, patch) = best?;
    (is_only_one && rank.problems < before.problems).then_some((what, patch))
}

/// Names of elements that differ in a byte from the one at this place.
fn names(bytes: &[u8], place: &walk::Place, patches: &mut Vec<Patch>) {
    let legal = grammar::children(place.parent).unwrap_or_default();
    let everywhere = [id::VOID, id::CRC32];
    for id in legal.iter().map(|(id, _)| *id).chain(everywhere) {
        let name = id.to_be_bytes();
        let name = name.get(id.leading_zeros() as usize / 8..).unwrap_or_default();
        let Some(found) = bytes.get(place.offset..place.offset + name.len()) else {
            continue;
        };
        let mut wrong = name.iter().zip(found).enumerate().filter(|(_, (a, b))| a != b);
        if let (Some((at, (&value, _))), None) = (wrong.next(), wrong.next()) {
            let offset = place.offset + at;
            patches.push(Patch { offset, value });
        }
    }
}

/// Sizes that differ in a byte from the one at this place and lead to something that can stand there.
fn sizes(bytes: &[u8], place: &walk::Place, patches: &mut Vec<Patch>) {
    let Some(&first) = bytes.get(place.offset) else { return };
    let start = place.offset + first.leading_zeros() as usize + 1;
    let Some(found) = bytes.get(start..bytes.len().min(start + MAX_SIZE_BYTES)) else {
        return;
    };
    let legal = grammar::children(place.parent).unwrap_or_default();
    let is_sibling = |id| legal.iter().any(|(sibling, _)| *sibling == id) || matches!(id, id::VOID | id::CRC32);
    let leads_on = |end: usize| {
        end == place.parent_end
            || (end < place.parent_end && Element::read(bytes, end).is_ok_and(|next| is_sibling(next.id)))
    };
    let mut size = [0; MAX_SIZE_BYTES];
    for at in 0..found.len() {
        for value in 0..=u8::MAX {
            for (to, from) in size.iter_mut().zip(found) {
                *to = *from;
            }
            let Some(byte) = size.get_mut(at) else { continue };
            if *byte == value {
                continue;
            }
            *byte = value;
            let Some((length, width)) = read_size(size.get(..found.len()).unwrap_or_default()) else {
                continue;
            };
            let end = usize::try_from(length)
                .ok()
                .and_then(|length| length.checked_add(start + width));
            if at < width && end.is_some_and(leads_on) {
                let offset = start + at;
                patches.push(Patch { offset, value });
            }
        }
    }
}

/// The tracks of the first blocks, as many as are looked at, and the first frame of each.
fn first_blocks(data: &[u8], first_cluster: usize) -> Vec<(u64, &[u8])> {
    let mut found = Vec::new();
    let mut position = first_cluster;
    while found.len() < MOST_BLOCKS
        && let Ok(cluster) = Element::read(data, position)
        && cluster.id == id::CLUSTER
    {
        let children = cluster.children(data).map_while(Result::ok);
        let blocks = children.filter_map(|child| match child.id {
            id::SIMPLE_BLOCK => Some(child),
            id::BLOCK_GROUP => child.child(data, id::BLOCK),
            _ => None,
        });
        let first_frames = blocks.filter_map(|block| {
            let payload = block.payload(data);
            let block = Block::parse(payload)?;
            let &(start, end) = block.frames.first()?;
            Some((block.track, payload.get(start..end)?))
        });
        found.extend(first_frames.take(MOST_BLOCKS));
        let Some(end) = cluster.end else { break };
        position = end;
    }
    found
}

/// The last byte of the name of VP8 or VP9, when the key pictures are of the other one.
fn wrong_codec(data: &[u8], first_cluster: usize, walk: &Walk) -> Option<Patch> {
    if walk.vpx.is_empty() {
        return None;
    }
    let blocks = first_blocks(data, first_cluster);
    walk.vpx.iter().find_map(|&(track, name)| {
        let frames = || {
            blocks
                .iter()
                .filter(|(found, _)| *found == track)
                .map(|&(_, frame)| frame)
        };
        let is_vp8 = |frame: &[u8]| frame.get(3..6) == Some(&[0x9D, 0x01, 0x2A]);
        let is_vp9 = |frame: &[u8]| {
            frame.first().is_some_and(|first| first >> 6 == 2) && frame.get(1..4) == Some(&[0x49, 0x83, 0x42])
        };
        let value = match (frames().any(is_vp8), frames().any(is_vp9)) {
            (true, false) => b'8',
            (false, true) => b'9',
            _ => return None,
        };
        (value != name.value).then_some(Patch { value, ..name })
    })
}

/// The number of the only track without blocks, when the blocks name another one.
fn wrong_number(data: &[u8], first_cluster: usize, walk: &Walk) -> Option<Patch> {
    let used: Vec<u64> = first_blocks(data, first_cluster)
        .iter()
        .map(|(track, _)| *track)
        .collect();
    let is_described = |number: &u64| walk.tracks.iter().any(|track| track.value == *number);
    let mut lost = used.iter().filter(|number| !is_described(number));
    let &number = lost.next()?;
    // a single block may be damaged itself
    if lost.next()? != &number || lost.any(|other| *other != number) {
        return None;
    }
    let count = walk.tracks.len() as u64;
    let same = |value| walk.tracks.iter().filter(|track| track.value == value).count();
    let unused = || walk.tracks.iter().filter(|track| !used.contains(&track.value));
    let strange = || unused().filter(|track| track.value == 0 || track.value > count || same(track.value) > 1);
    let track = if strange().count() == 1 {
        strange().next()
    } else {
        unused().next().filter(|_| unused().count() == 1)
    };
    Some(Patch {
        offset: track?.offset?,
        value: u8::try_from(number).ok()?,
    })
}
