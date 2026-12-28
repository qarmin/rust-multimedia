//! Looks at the blocks behind a lost start.

use alloc::{collections::BTreeMap, vec::Vec};

use super::super::{
    block::Block,
    chain::{MOST_TRACKS, find_blocks, read_block, try_read},
    ids::{BLOCK_GROUP, CLUSTER, SIMPLE_BLOCK, TIMESTAMP, is_harmless},
};
use crate::{error::Result, input::Input};

/// Packets of each track that are looked at.
const MOST_PACKETS: usize = 32;
/// More than any cluster has, as its times have 16 bits.
const MOST_ELEMENTS: usize = 1 << 16;

#[derive(Debug, Clone, Copy)]
pub(super) struct FoundPacket {
    pub(super) offset: u64,
    pub(super) bytes: u64,
    /// Of its block. Without the time of the cluster when that is lost.
    pub(super) ticks: i64,
    pub(super) is_time_whole: bool,
}

/// What the blocks tell about their tracks.
#[derive(Debug, Default)]
pub(super) struct Survey {
    pub(super) tracks: BTreeMap<u64, Vec<FoundPacket>>,
    /// Whether the start of the first cluster is lost, too.
    pub(super) is_cluster_lost: bool,
    /// The time of the last block of each track in that cluster.
    pub(super) last: BTreeMap<u64, i64>,
    /// The time of the first block of each track behind it.
    pub(super) next: BTreeMap<u64, i64>,
}

impl Survey {
    /// Goes over the blocks from `start` until enough is known.
    pub(super) fn new(input: &mut Input<'_>, start: u64) -> Result<Self> {
        let mut survey = Self::default();
        let size = input.size();
        let mut position = start;
        let mut time = None;
        for _ in 0..MOST_ELEMENTS {
            if position >= size || survey.is_complete(time.is_some()) {
                break;
            }
            let element = try_read(input, position)?;
            let Some(element) = element.filter(|element| element.id == CLUSTER || element.end().is_some()) else {
                // Behind damage the next cluster still tells its time.
                match find_blocks(input, position + 1)? {
                    Some(place) => position = place,
                    None => break,
                }
                continue;
            };
            let end = element.end().unwrap_or(size).min(size);
            position = end;
            match element.id {
                CLUSTER => position = element.body,
                TIMESTAMP => time = Some(element.uint(input)?.cast_signed()),
                SIMPLE_BLOCK | BLOCK_GROUP => {
                    if let Some((place, block)) = read_block(input, element, end)? {
                        survey.add(place, &block, time);
                    }
                }
                id if is_harmless(id) => {}
                _ => match find_blocks(input, element.start + 1)? {
                    Some(place) => position = place,
                    None => break,
                },
            }
        }
        Ok(survey)
    }

    fn is_complete(&self, has_time: bool) -> bool {
        let has_enough = !self.tracks.is_empty() && self.tracks.values().all(|packets| packets.len() >= MOST_PACKETS);
        has_time && has_enough && (!self.is_cluster_lost || self.last.keys().all(|track| self.next.contains_key(track)))
    }

    fn add(&mut self, place: u64, block: &Block, time: Option<i64>) {
        if !self.tracks.contains_key(&block.track) && self.tracks.len() >= MOST_TRACKS as usize {
            return;
        }
        let ticks = time.unwrap_or(0).saturating_add(i64::from(block.time));
        if time.is_some() {
            self.next.entry(block.track).or_insert(ticks);
        } else {
            self.is_cluster_lost = true;
            self.last.insert(block.track, ticks);
        }
        let packets = self.tracks.entry(block.track).or_default();
        let mut offset = place + block.header_bytes;
        for &bytes in &block.packets {
            if packets.len() < MOST_PACKETS {
                packets.push(FoundPacket {
                    offset,
                    bytes,
                    ticks,
                    is_time_whole: time.is_some(),
                });
            }
            offset += bytes;
        }
    }
}
