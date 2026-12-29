//! Whether the times that clusters and single blocks tell can be right.

use super::{
    Clock, Frame, MatroskaDemuxer, STREAM_REACH,
    block::{self, Block},
    ebml::Element,
    ids::{BLOCK, BLOCK_GROUP, CLUSTER, SIMPLE_BLOCK, TIMESTAMP},
};
use crate::{
    error::{Error, Result},
    problem::Problem,
};

/// Elements in a cluster, whose times are numbers of 16 bits.
const MOST_IN_CLUSTER: usize = 1 << 14;
/// Elements up to the next packet of a track, between pictures and other sound.
const MOST_NEAR: usize = 64;

impl Clock {
    /// Remembers the time of a block in ticks.
    pub(super) fn note_told(&mut self, ticks: i64) {
        self.told_step = self.told.map_or(0, |last| ticks.saturating_sub(last));
        self.told = Some(ticks);
    }
}

/// What an element between the packets tells about the time.
enum Mark {
    Cluster,
    ClusterTime(u64),
    /// Of a packet of the wanted track, counted from the start of its cluster.
    Packet(i64),
    Other,
}

impl MatroskaDemuxer<'_> {
    /// Whether the packet behind `frame` tells a time before `limit`.
    pub(super) fn goes_on_before(&mut self, frame: Frame, limit: i64) -> Result<bool> {
        let Some(track) = self.streams.get(frame.stream).map(|stream| stream.number) else {
            return Ok(false);
        };
        if self.walk.frames.iter().any(|next| next.stream == frame.stream) {
            return Ok(false);
        }
        let next = self.next_told(track, frame.offset)?;
        let stream = self.streams.get(frame.stream);
        Ok(next
            .zip(stream)
            .is_some_and(|(next, stream)| stream.samples(next) < limit))
    }

    /// The time that the next block of a track tells, `None` when it is not near. Recorders write single wrong times, and only the next one tells whether sound is missing.
    fn next_told(&mut self, track: u64, from: u64) -> Result<Option<i128>> {
        let mut position = self.walk.position;
        let mut cluster_time = self.walk.cluster_time;
        for _ in 0..MOST_NEAR {
            if self.is_stream && position.saturating_sub(from) > STREAM_REACH {
                break;
            }
            let Some((mark, next)) = self.mark_at(position, track)? else {
                break;
            };
            match mark {
                Mark::ClusterTime(time) => cluster_time = time,
                Mark::Packet(time) => {
                    let ticks = i128::from(cluster_time) + i128::from(time);
                    return Ok(Some(ticks * i128::from(self.scale)));
                }
                Mark::Cluster | Mark::Other => {}
            }
            position = next;
        }
        Ok(None)
    }

    /// Reads the element at a place for a way that looks ahead, `None` at the end and at something broken. Also returns where the next one begins.
    fn mark_at(&mut self, position: u64, track: u64) -> Result<Option<(Mark, u64)>> {
        fn good<T>(read: Result<Option<T>>) -> Result<Option<T>> {
            match read {
                Err(error) if error.is_damage() => Ok(None),
                read => read,
            }
        }
        let Some(element) = good(Element::read(&mut self.input, position..self.end))? else {
            return Ok(None);
        };
        if element.id == CLUSTER {
            return Ok(Some((Mark::Cluster, element.body)));
        }
        let Some(end) = element.end().filter(|&end| end <= self.end) else {
            return Ok(None);
        };
        let block = match element.id {
            SIMPLE_BLOCK | BLOCK => Some(element),
            BLOCK_GROUP => good(Element::read(&mut self.input, element.body..end))?.filter(|part| part.id == BLOCK),
            TIMESTAMP => {
                let time = good(element.uint(&mut self.input).map(Some))?;
                return Ok(time.map(|time| (Mark::ClusterTime(time), end)));
            }
            _ => None,
        };
        let mut mark = Mark::Other;
        if let Some(block) = block {
            let bytes = end.saturating_sub(block.body);
            let len = bytes.min(block::MAX_HEADER_BYTES as u64) as usize;
            let start = self.input.up_to(block.body, len)?;
            if let Some(found) = Block::parse(start, bytes).filter(|found| found.track == track) {
                mark = Mark::Packet(found.time.into());
            }
        }
        Ok(Some((mark, end)))
    }

    /// Corrects the time of the cluster at the first block, which stands at `position`, when it does not fit to the sound before but the start of the next cluster does. That is so when the time is damaged, and when the start of the cluster is lost and the time is still that of the one before.
    pub(super) fn check_cluster_time(&mut self, position: u64) -> Result<()> {
        /// Of rounding.
        const TOLERANCE: i64 = 2;
        /// A recorder may tell odd times for a few packets.
        const MOST_ODD_PACKETS: i64 = 8;
        let mut clocks = self.streams.iter().zip(&self.walk.clocks);
        let known = clocks.find_map(|(stream, clock)| Some((stream.number, clock.told?, clock.told_step.max(0))));
        let Some((track, told, step)) = known else {
            return Ok(());
        };
        let Some(first) = self.first_in_cluster(position, track)? else {
            return Ok(());
        };
        let old = i64::try_from(self.walk.cluster_time).unwrap_or(i64::MAX);
        let start = old.saturating_add(first);
        // The first packet of Vorbis has no samples, so a cluster behind it may begin at the same time.
        let is_back = start < told || (start == told && step > 0);
        let is_gap = step > 0 && start.saturating_sub(told) > step.saturating_mul(2).saturating_add(TOLERANCE);
        if !(is_back || is_gap) || position < self.walk.compared {
            return Ok(());
        }
        let Some((right, packets)) = self.time_before_next(position, track, step)? else {
            return Ok(());
        };
        let start = right.saturating_add(first);
        let is_believed = if is_back {
            start > told
        } else {
            start.abs_diff(told.saturating_add(step)) <= (step / 2 + TOLERANCE).unsigned_abs()
        };
        if right.abs_diff(old) <= step.saturating_add(TOLERANCE).unsigned_abs() || !is_believed {
            return Ok(());
        }
        let Ok(right) = u64::try_from(right) else {
            return Ok(());
        };
        self.walk.cluster_time = right;
        if self.walk.has_told_time && packets >= MOST_ODD_PACKETS {
            let error = Error::damaged("wrong time of a cluster", position);
            self.problems.push(Problem::of_container(&error));
        }
        Ok(())
    }

    /// Time of the first packet of a track in the rest of a cluster, counted from its start.
    fn first_in_cluster(&mut self, mut position: u64, track: u64) -> Result<Option<i64>> {
        for _ in 0..MOST_NEAR {
            match self.mark_at(position, track)? {
                Some((Mark::Packet(time), _)) => return Ok(Some(time)),
                None | Some((Mark::Cluster, _)) => break,
                Some((_, next)) => position = next,
            }
        }
        Ok(None)
    }

    /// The time that a cluster should have so that its last packet ends where the next cluster begins, and how many packets it has.
    fn time_before_next(&mut self, from: u64, track: u64, step: i64) -> Result<Option<(i64, i64)>> {
        let mut position = from;
        let mut packets = 0;
        let (mut first, mut last) = (0, 0);
        let mut next_time = None;
        let mut is_behind = false;
        for _ in 0..MOST_IN_CLUSTER {
            if self.is_stream && position.saturating_sub(from) > STREAM_REACH {
                break;
            }
            let Some((mark, next)) = self.mark_at(position, track)? else {
                break;
            };
            match mark {
                Mark::Cluster if is_behind => break,
                Mark::Cluster => is_behind = true,
                Mark::ClusterTime(time) => next_time = is_behind.then_some(time),
                Mark::Packet(time) if is_behind => {
                    self.walk.compared = position;
                    let steps = packets - 1;
                    let step = if steps > 0 {
                        (last - first + steps / 2) / steps
                    } else {
                        step
                    };
                    let next_time = next_time.and_then(|time| i64::try_from(time).ok());
                    return Ok(next_time
                        .filter(|_| packets > 0 && step > 0)
                        .map(|next| (next.saturating_add((time - last).saturating_sub(step)), packets)));
                }
                Mark::Packet(time) => {
                    if packets == 0 {
                        first = time;
                    }
                    last = time;
                    packets += 1;
                }
                Mark::Other => {}
            }
            position = next;
        }
        self.walk.compared = position;
        Ok(None)
    }
}
