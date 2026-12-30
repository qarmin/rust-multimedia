//! Clusters whose name or size is wrong.

use std::borrow::Cow;

use super::{
    CRC_BYTES, Cluster, MkvDemuxer,
    block::Block,
    element::{Children, Element, id, is_top_level, read_size},
};
use crate::error::Error;

/// Elements that have to follow each other without a contradiction where nothing but the data tells that one begins.
const PROOFS: usize = 3;

const MAX_SIZE_BYTES: usize = 8;

const fn belongs_to_clusters(id: u32) -> bool {
    matches!(
        id,
        id::TIMESTAMP | id::SIMPLE_BLOCK | id::BLOCK_GROUP | id::POSITION | id::PREVIOUS_SIZE | id::VOID | id::CRC32
    )
}

impl MkvDemuxer<'_> {
    /// Whether an element is whole and followed by one that can follow it.
    fn leads_on(&self, element: &Element) -> bool {
        element.end.is_some_and(|end| {
            end == self.data.len()
                || (end < self.data.len()
                    && self
                        .element_in_cluster(end)
                        .is_ok_and(|next| belongs_to_clusters(next.id) || is_top_level(next.id)))
        })
    }

    fn first_child(&self, start: usize) -> Option<Element> {
        let child = Element::read(self.data, start).ok()?;
        let size = child.end?.checked_sub(child.start)?;
        let is_likely = match child.id {
            id::TIMESTAMP => (1..=size_of::<u64>()).contains(&size),
            id::CRC32 => size == CRC_BYTES,
            _ => false,
        };
        (is_likely && self.leads_on(&child)).then_some(child)
    }

    /// Whether something that belongs into a cluster begins here.
    pub(super) fn begins_content(&self, start: usize) -> bool {
        let read = Element::read(self.data, start);
        read.is_ok_and(|child| belongs_to_clusters(child.id) && self.leads_on(&child))
    }

    /// Where the content of a cluster begins that has one wrong byte in its name or its size.
    pub(super) fn damaged_cluster(&self, offset: usize) -> Option<usize> {
        let name = id::CLUSTER.to_be_bytes();
        let start = offset + name.len();
        let found = self.data.get(offset..start)?;
        let wrong = name.iter().zip(found).filter(|(right, found)| right != found);
        if wrong.count() > 1 {
            return None;
        }
        (start + 1..=start + MAX_SIZE_BYTES).find(|&start| self.first_child(start).is_some())
    }

    /// Goes into such a cluster and tells what is wrong with it.
    pub(super) fn enter_damaged_cluster(&mut self, offset: usize) -> Option<Error> {
        self.cursor.position = self.damaged_cluster(offset)?;
        self.cursor.cluster = Some(Cluster { end: None, time: 0 });
        self.cursor.correction = None;
        self.cursor.is_badly_damaged = false;
        Some(Error::Malformed {
            what: "header of a Matroska cluster",
            offset: offset as u64,
        })
    }

    /// Whether what stands where a cluster ends, or reaches over its end, is one more part of it.
    pub(super) fn goes_on(&self, offset: usize) -> bool {
        Element::read(self.data, offset)
            .is_ok_and(|next| matches!(next.id, id::SIMPLE_BLOCK | id::BLOCK_GROUP) && self.leads_on(&next))
    }

    /// Corrects the end of the current cluster when what stands at `offset` shows that its size is wrong.
    pub(super) fn correct_size(&mut self, cluster: Cluster, offset: usize) -> Option<Error> {
        cluster.end?;
        let next = Element::read(self.data, offset).ok()?;
        self.cursor.cluster = if is_top_level(next.id) && self.is_top_level_at(&next) {
            None
        } else if self.goes_on(offset) {
            Some(Cluster { end: None, ..cluster })
        } else {
            return None;
        };
        self.cursor.position = offset;
        Some(Error::Malformed {
            what: "size of a Matroska cluster",
            offset: offset as u64,
        })
    }

    fn is_top_level_at(&self, element: &Element) -> bool {
        if element.id == id::CLUSTER {
            self.first_child(element.start).is_some()
        } else {
            self.leads_on(element)
        }
    }
    fn is_block(&self, element: &Element) -> bool {
        let payload = self.payload_in_cluster(element);
        let block = match element.id {
            id::SIMPLE_BLOCK => Block::parse(&payload),
            id::BLOCK_GROUP => Children::of(&payload)
                .map_while(Result::ok)
                .find(|child| child.id == id::BLOCK)
                .and_then(|block| Block::parse(block.payload(&payload))),
            _ => None,
        };
        block.is_some_and(|block| self.tracks.iter().any(|track| u64::from(track.info.id) == block.track))
    }

    /// Whether a block of a known track begins here and others follow it.
    fn begins_blocks(&self, offset: usize) -> bool {
        let mut position = offset;
        for proof in 0..PROOFS {
            if position == self.data.len() {
                return proof > 0;
            }
            let Ok(element) = self.element_in_cluster(position) else {
                return false;
            };
            if proof > 0 && is_top_level(element.id) {
                return self.is_top_level_at(&element);
            }
            let Some(end) = element.end.filter(|&end| end <= self.data.len()) else {
                return false;
            };
            if !self.is_block(&element) {
                return false;
            }
            position = end;
        }
        true
    }

    /// Where the current cluster goes on behind an element that makes no sense.
    fn next_in_cluster(&self, cluster: Cluster, offset: usize) -> Option<usize> {
        let [first_of_cluster, ..] = id::CLUSTER.to_be_bytes();
        let limit = cluster.end.unwrap_or(self.data.len()).min(self.data.len());
        let from = offset + 1;
        let rest = self.data.get(from..limit)?;
        let marks = [id::SIMPLE_BLOCK as u8, id::BLOCK_GROUP as u8, first_of_cluster];
        let found = memchr::memchr3_iter(marks[0], marks[1], marks[2], rest)
            .map(|at| from + at)
            .take_while(|_| !self.cancel.is_cancelled())
            .find(|&at| {
                let is_cluster = || {
                    Element::read(self.data, at)
                        .is_ok_and(|found| found.id == id::CLUSTER && self.is_top_level_at(&found))
                };
                self.begins_blocks(at) || is_cluster()
            });
        found.or(cluster.end.filter(|&end| end <= self.data.len()))
    }

    /// The block between two places when one byte of its name or its size is wrong.
    fn damaged_block(&self, offset: usize, end: usize) -> Option<Element> {
        // bytes that are missing look like a wrong size as well
        if self.cursor.is_badly_damaged {
            return None;
        }
        (1..=MAX_SIZE_BYTES).find_map(|width| {
            let start = offset + 1 + width;
            let size = end.checked_sub(start)? as u64;
            if size >= (1 << (7 * width)) - 1 {
                return None;
            }
            let size = size | 1 << (7 * width);
            let size = size.to_be_bytes();
            let header = self.data.get(offset..start)?;
            let is_right = |id: u32| {
                let right = [id as u8]
                    .into_iter()
                    .chain(size.iter().copied().skip(size.len() - width));
                right.zip(header).filter(|(right, found)| right != *found).count() == 1
            };
            let id = [id::SIMPLE_BLOCK, id::BLOCK_GROUP]
                .into_iter()
                .find(|&id| is_right(id))?;
            Some(Element {
                id,
                offset,
                start,
                end: Some(end),
            })
        })
    }

    /// Goes on behind an element of a cluster that makes no sense, or reads it as the block it was. Returns whether that is
    /// possible.
    pub(super) fn step_over(&mut self, cluster: Cluster, offset: usize) -> bool {
        let Some(next) = self.next_in_cluster(cluster, offset) else {
            return false;
        };
        self.cursor.position = next;
        let read_before = self.cursor.frames.len();
        if let Some(block) = self.damaged_block(offset, next) {
            // what is wrong is told already
            let _ = self.read_blocks(&block, cluster);
        }
        #[cfg(feature = "repair")]
        {
            self.gap.is_open |= self.cursor.frames.len() == read_before;
        }
        #[cfg(not(feature = "repair"))]
        let _ = read_before;
        true
    }
    /// The block that an element of a cluster was before a byte of its header was damaged, when nothing sensible follows
    /// the element or nobody knows it.
    pub(super) fn as_written(&self, element: &Element, cluster: Cluster) -> Option<Element> {
        let end = element.end?;
        let is_known = belongs_to_clusters(element.id);
        let has_block_behind = cluster.end == Some(end) || end == self.data.len() || self.begins_blocks(end);
        if is_known && has_block_behind {
            return None;
        }
        let in_place = (!is_known).then(|| self.damaged_block(element.offset, end)).flatten();
        let block = in_place.or_else(|| {
            let next = self.next_in_cluster(cluster, element.offset)?;
            // else the one behind this is damaged
            let is_alone = self.damaged_block(end, next).is_none();
            self.damaged_block(element.offset, next).filter(|_| is_alone)
        })?;
        self.is_block(&block).then_some(block)
    }

    /// Corrects the first bytes of a block, and returns whether that was necessary.
    pub(super) fn correct_block(&self, block: &mut Cow<'_, [u8]>) -> bool {
        let has_wrong_track = self.correct_track(block);
        correct_flags(block) || has_wrong_track
    }

    /// Puts the number of the only track into a block that names another one.
    fn correct_track(&self, block: &mut Cow<'_, [u8]>) -> bool {
        const MARKER: u8 = 0x80;
        const LARGEST: u32 = 126;
        let ([track], true) = (self.tracks.as_slice(), self.errors.is_empty()) else {
            return false;
        };
        let right = track.info.id;
        if right > LARGEST || block.first().is_none_or(|&found| found == MARKER | right as u8) {
            return false;
        }
        if let Some(first) = block.to_mut().first_mut() {
            *first = MARKER | right as u8;
        }
        true
    }
}

/// Several frames in one block are not believed when bits that nobody uses are set as well.
fn correct_flags(block: &mut Cow<'_, [u8]>) -> bool {
    const RESERVED: u8 = 0x70;
    const LACING: u8 = 0x06;
    const BEHIND_TRACK: usize = 2;
    let at = read_size(block).map_or(0, |(_, width)| width + BEHIND_TRACK);
    let Some(&flags) = block.get(at) else { return false };
    let is_wrong = flags & RESERVED != 0 && flags & LACING != 0;
    if is_wrong && let Some(flags) = block.to_mut().get_mut(at) {
        *flags = 0;
    }
    is_wrong
}
