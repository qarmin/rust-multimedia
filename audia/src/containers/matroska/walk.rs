//! The way over the elements of the clusters, and the times of the packets in them.

use alloc::vec::Vec;

use super::{
    BlockPlace, Frame, MatroskaDemuxer, Placed, STREAM_BLOCK_BYTES, STREAM_REACH, Step, Stream, Walk,
    block::{self, Block},
    checksums,
    ebml::Element,
    ids::{
        BLOCK, BLOCK_GROUP, CLUSTER, CUES, DISCARD_PADDING, REFERENCE_BLOCK, SIMPLE_BLOCK, TIMESTAMP, is_harmless,
        is_top,
    },
    missing_behind,
    packing::Packing,
    timing::Timing,
    unpack,
};
use crate::{
    error::{Error, Result},
    media::Trim,
    problem::Problem,
};

/// Lengths of the pieces of a packet, none longer than `most`.
fn cut(bytes: u64, most: u64) -> impl Iterator<Item = u64> {
    let whole = bytes / most;
    let rest = bytes % most;
    let last = (rest > 0 || whole == 0).then_some(rest);
    (0..whole).map(move |_| most).chain(last)
}
impl MatroskaDemuxer<'_> {
    /// Goes to the next packet of sound without reading it.
    pub(super) fn advance(&mut self) -> Result<Option<Placed>> {
        loop {
            if let Some(frame) = self.walk.frames.pop_front() {
                return self.place(frame).map(Some);
            }
            if matches!(self.step()?, Step::End) {
                return Ok(None);
            }
        }
    }

    /// Goes over one element, into clusters. The packets of a block are listed afterwards.
    pub(crate) fn step(&mut self) -> Result<Step> {
        let position = self.walk.position;
        let read = Element::read(&mut self.input, position..self.end);
        self.learn_end();
        let element = match read {
            Ok(Some(element)) => element,
            Ok(None) if self.has_more()? => return Ok(Step::Other),
            Ok(None) => return self.finish(),
            Err(error) if error.is_damage() => return Err(self.recover(position, error)?),
            Err(error) => return Err(error),
        };
        if element.id == CLUSTER {
            self.enter(element)?;
            return Ok(Step::Cluster);
        }
        let limit = self.walk.cluster_end.filter(|&end| end > position);
        let wrong = |what| Error::damaged(what, position);
        let is_too_long = self.is_stream
            && matches!(element.id, SIMPLE_BLOCK | BLOCK_GROUP)
            && element.size.is_some_and(|size| size > STREAM_BLOCK_BYTES);
        if limit.is_none()
            && !is_too_long
            && element
                .end()
                .is_some_and(|end| end > self.end && end <= self.input.size())
        {
            self.widen();
        }
        let end = element.end().filter(|&end| end <= limit.unwrap_or(self.end));
        let Some(end) = end.filter(|_| !is_too_long) else {
            return Err(self.recover(position, wrong("an element of Matroska is longer than its place"))?);
        };
        let mut step = Step::Other;
        match element.id {
            TIMESTAMP => match element.uint(&mut self.input) {
                Ok(time) => {
                    self.walk.cluster_time = time;
                    (self.walk.is_time_new, self.walk.has_told_time) = (true, true);
                }
                Err(error) if error.is_damage() => return Err(self.recover(position, error)?),
                Err(error) => return Err(error),
            },
            SIMPLE_BLOCK => {
                let Some(block) = self.read_block(element, end, 0)? else {
                    return Err(self.recover(position, wrong("a block of packets makes no sense"))?);
                };
                step = Step::Block(block);
            }
            BLOCK_GROUP => {
                let parts = element.children(&mut self.input, end)?;
                let find = |id| parts.iter().find(|part| part.id == id);
                let discarded = match find(DISCARD_PADDING).map(|padding| padding.int(&mut self.input)) {
                    None => 0,
                    Some(Ok(padding)) => padding,
                    Some(Err(error)) if error.is_damage() => return Err(self.recover(position, error)?),
                    Some(Err(error)) => return Err(error),
                };
                let block = find(BLOCK)
                    .copied()
                    .filter(|block| block.end().is_some_and(|block| block <= end));
                let read = match block {
                    Some(block) => self.read_block(block, block.place(end).end, discarded)?,
                    None => None,
                };
                let Some(block) = read else {
                    return Err(self.recover(position, wrong("a group of blocks makes no sense"))?);
                };
                step = Step::Block(BlockPlace {
                    place: position..end,
                    is_key: find(REFERENCE_BLOCK).is_none(),
                    ..block
                });
            }
            id if is_harmless(id) => {
                if is_top(id) {
                    step = Step::Top(element);
                }
                self.head.has_cues |= id == CUES;
                if id == CUES && checksums::is_right(&mut self.input, element, end)? == Some(false) {
                    let error = wrong("wrong checksum of the table of times");
                    self.problems.push(Problem::of_container(&error));
                }
            }
            _ => return Err(self.recover(position, wrong("an unknown element is between the packets"))?),
        }
        if matches!(step, Step::Block(_)) {
            self.walk.last = Some(position);
        }
        self.walk.position = end;
        Ok(step)
    }

    /// Whether clusters go on behind the end that the segment tells.
    fn has_more(&mut self) -> Result<bool> {
        let size = self.input.size();
        if self.end >= size {
            return Ok(false);
        }
        let has_cluster = match Element::read(&mut self.input, self.end..size) {
            Ok(next) => next.is_some_and(|next| next.id == CLUSTER),
            Err(error) if error.is_damage() => false,
            Err(error) => return Err(error),
        };
        if has_cluster {
            self.widen();
        }
        Ok(has_cluster)
    }

    /// Takes note of the end of a stream that was just reached.
    pub(super) const fn learn_end(&mut self) {
        let size = self.input.size();
        if self.end > size {
            self.missing = self.missing.saturating_add(missing_behind(self.end, size));
            self.end = size;
        }
    }

    /// The size of the segment is too small.
    fn widen(&mut self) {
        let error = Error::damaged("the segment is longer than the file tells", self.end);
        self.problems.push(Problem::of_container(&error));
        self.end = self.input.size();
    }

    /// The end of the file, which may come too early.
    fn finish(&mut self) -> Result<Step> {
        if core::mem::take(&mut self.missing) > 0 {
            return Err(Error::truncated("the rest of the file is missing", self.end));
        }
        Ok(Step::End)
    }

    fn enter(&mut self, cluster: Element) -> Result<()> {
        if self.walk.is_counted && self.index.last().is_none_or(|last| last.position < cluster.start) {
            self.index.push(self.walk.clone());
        }
        let end = cluster.end().filter(|&end| end <= self.end);
        // Behind a longer one a stream could not go back to its start.
        let is_in_reach = !self.is_stream || cluster.size.is_some_and(|size| size <= STREAM_REACH);
        if let Some(end) = end.filter(|_| is_in_reach && self.is_only_sound && self.checked < cluster.start) {
            if checksums::is_right(&mut self.input, cluster, end)? == Some(false) {
                let error = Error::damaged("wrong checksum of a cluster", cluster.start);
                self.problems.push(Problem::of_container(&error));
            }
            self.checked = cluster.start;
        }
        self.walk.position = cluster.body;
        self.walk.last = Some(cluster.start);
        self.walk.cluster_end = end;
        self.walk.told_end = cluster.end();
        Ok(())
    }

    /// Lists the packets of a block. Returns `None` when it makes no sense.
    fn read_block(&mut self, block: Element, end: u64, discarded: i64) -> Result<Option<BlockPlace>> {
        /// Behind the time.
        const FLAGS: usize = 2;
        const KEY: u8 = 0x80;
        let bytes = end - block.body;
        let len = bytes.min(block::MAX_HEADER_BYTES as u64) as usize;
        let start = self.input.exactly(block.body, len, "a block of packets")?;
        let Some(found) = Block::parse(start, bytes) else {
            return Ok(None);
        };
        let flags = start.get(found.time_place + FLAGS).copied().unwrap_or(0);
        if core::mem::take(&mut self.walk.is_time_new) {
            self.check_cluster_time(block.start)?;
        }
        let ticks = i128::from(self.walk.cluster_time) + i128::from(found.time);
        let place = BlockPlace {
            place: block.start..end,
            track: found.track,
            ticks: i64::try_from(ticks).unwrap_or(i64::MAX),
            time_offset: block.body + found.time_place as u64,
            is_key: flags & KEY != 0,
        };
        let Some(stream) = self.streams.iter().position(|stream| stream.number == found.track) else {
            #[cfg(feature = "repair")]
            if self.undescribed.contains(&found.track) {
                return Ok(Some(place));
            }
            // Of another track, unless it does not exist at all.
            return Ok((!self.is_only_sound).then_some(place));
        };
        if let Some(clock) = self.walk.clocks.get_mut(stream) {
            clock.note_told(place.ticks);
        }
        let mut told = Some(ticks * i128::from(self.scale));
        let mut offset = block.body + found.header_bytes;
        let is_packed = matches!(
            self.streams.get(stream),
            Some(Stream {
                packing: Packing::Zlib,
                ..
            })
        );
        let clock = self.walk.clocks.get(stream).filter(|_| !is_packed);
        let most = clock.and_then(|clock| clock.timing.most_bytes());
        let packets: Vec<_> = found
            .packets
            .into_iter()
            .flat_map(|bytes| cut(bytes, most.unwrap_or(u64::MAX)))
            .collect();
        let count = packets.len();
        for (index, bytes) in packets.into_iter().enumerate() {
            let is_edge = if discarded < 0 { index == 0 } else { index + 1 == count };
            let discarded = if is_edge { discarded } else { 0 };
            if bytes > 0 {
                self.walk.frames.push_back(Frame {
                    stream,
                    offset,
                    bytes,
                    told: told.take(),
                    discarded,
                });
            }
            offset += bytes;
        }
        Ok(Some(place))
    }

    /// Finds the time of a packet: behind the last one, unless the file tells of a gap.
    fn place(&mut self, frame: Frame) -> Result<Placed> {
        let scale = i128::from(self.scale);
        let (Some(stream), Some(clock)) = (
            self.streams.get_mut(frame.stream),
            self.walk.clocks.get_mut(frame.stream),
        ) else {
            return Err(Error::damaged("a packet belongs to no track", frame.offset));
        };
        let duration = if matches!(stream.packing, Packing::Zlib) {
            self.unpacked = unpack(&mut self.input, &stream.packing, frame)?;
            let data = self.unpacked.as_deref();
            data.and_then(|data| clock.timing.duration(data, data.len() as u64))
        } else {
            let prefix = stream.packing.prefix();
            let len = frame.bytes.min(Timing::BYTES as u64) as usize;
            let start = self.input.up_to(frame.offset, len)?;
            if prefix.is_empty() {
                clock.timing.duration(start, frame.bytes)
            } else {
                let bytes = frame.bytes + prefix.len() as u64;
                clock.timing.duration(&[prefix, start].concat(), bytes)
            }
        };
        let told = frame.told.map(|told| stream.samples(told));
        let samples = i64::from(duration.unwrap_or(0));
        let expected = clock.next.or(told).unwrap_or(0);
        let rounding = stream.samples(2 * scale).saturating_add(1);
        let gap = told.map_or(0, |told| told.saturating_sub(expected));
        // The time of a broken packet is not believed, the next good one tells a gap as well.
        let is_broken = duration.is_none() && clock.next.is_some();
        let mut is_gap = !is_broken && gap > rounding.max(samples / 2);
        if is_gap {
            let end = told.unwrap_or(0).saturating_add(samples);
            is_gap = !self.goes_on_before(frame, end.saturating_sub(gap / 2))?;
        }
        let (Some(stream), Some(clock)) = (
            self.streams.get_mut(frame.stream),
            self.walk.clocks.get_mut(frame.stream),
        ) else {
            return Err(Error::damaged("a packet belongs to no track", frame.offset));
        };
        let time = if is_gap {
            // Mostly some whole packets are missing.
            let whole = (gap + samples / 2).checked_div(samples).unwrap_or(0) * samples;
            let is_whole = whole.abs_diff(gap) <= rounding.unsigned_abs();
            expected.saturating_add(if is_whole { whole } else { gap })
        } else {
            expected
        };
        let time = time.max(clock.reached);
        clock.reached = time;
        let next = time.saturating_add(samples);
        clock.note(samples, clock.next.map_or(0, |next| time.saturating_sub(next)));
        // Nothing is known of the time after a packet that only prepares the next one.
        if !is_broken {
            clock.next = duration.filter(|&samples| samples > 0).map(|_| next);
        }
        let is_silent = core::mem::take(&mut clock.is_new) && clock.timing.needs_two_packets();
        if clock.next.is_some() || duration.is_none() {
            stream.origin.get_or_insert(time);
        }
        let origin = stream.origin.unwrap_or(time);
        let discarded = stream.samples(i128::from(frame.discarded.unsigned_abs()));
        let discarded = u32::try_from(discarded)
            .unwrap_or(u32::MAX)
            .saturating_mul(stream.factor);
        let (time, duration) = if is_silent { (next, Some(0)) } else { (time, duration) };
        Ok(Placed {
            frame,
            time: time.saturating_sub(origin).saturating_sub(stream.delay),
            duration,
            trim: Trim {
                start: if frame.discarded < 0 { discarded } else { 0 },
                end: if frame.discarded > 0 { discarded } else { 0 },
            },
        })
    }

    /// Starts anew at a place that was reached before.
    pub(super) fn go_to(&mut self, walk: Walk) {
        self.walk = walk;
        for clock in &mut self.walk.clocks {
            clock.is_new = true;
        }
    }
}
