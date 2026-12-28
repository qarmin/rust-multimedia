//! Matroska and `WebM` (RFC 9559).

mod block;
pub(crate) mod chain;
pub(crate) mod checksums;
pub(crate) mod ebml;
#[cfg(any(feature = "repair", feature = "tags"))]
pub(crate) mod encode;
#[cfg(feature = "repair")]
pub(crate) mod headless;
pub(crate) mod ids;
mod open;
mod recovery;
#[cfg(feature = "repair")]
mod remains;
mod timing;
mod tracks;
#[cfg(feature = "repair")]
mod writer;

use std::{borrow::Cow, collections::VecDeque, ops::Range};

use self::{
    block::Block,
    ebml::Element,
    ids::{
        BLOCK, BLOCK_GROUP, CLUSTER, CUES, DISCARD_PADDING, REFERENCE_BLOCK, SIMPLE_BLOCK, TIMESTAMP, is_harmless,
        is_top,
    },
    timing::Timing,
};
#[cfg(feature = "repair")]
pub(crate) use self::{
    timing::Timing as PacketTiming,
    writer::{Content, SegmentWriter},
};
use super::{ContainerFormat, Demuxer};
use crate::{
    error::{Error, Result},
    input::Input,
    media::{Codec, Packet, Track, Trim},
    problem::{Problem, Problems},
};

const NANOSECONDS: i128 = 1_000_000_000;

/// What does not change of a track while its packets are read.
#[derive(Debug)]
pub(crate) struct Stream {
    pub(crate) number: u64,
    /// Of the coded sound.
    pub(crate) sample_rate: u32,
    pub(crate) prefix: Vec<u8>,
    /// Samples in front of the start that are not to be played.
    delay: i64,
    /// Time of the first packet, which is where the sound starts.
    origin: Option<i64>,
    /// Decoded samples for each sample of the coded sound.
    factor: u32,
}

impl Stream {
    pub(crate) fn samples(&self, nanoseconds: i128) -> i64 {
        let samples = nanoseconds.saturating_mul(i128::from(self.sample_rate));
        let samples = samples.saturating_add(NANOSECONDS / 2).div_euclid(NANOSECONDS);
        i64::try_from(samples).unwrap_or(i64::MAX)
    }
}

/// Counts the samples of a track.
#[derive(Debug, Clone)]
struct Clock {
    timing: Timing,
    /// Where the next packet should start.
    next: Option<i64>,
    /// Start of the last packet, behind which times do not go back.
    reached: i64,
    /// The decoder has not seen the last packet.
    is_new: bool,
}

/// A packet whose place in the file is known.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Frame {
    pub(crate) stream: usize,
    pub(crate) offset: u64,
    pub(crate) bytes: u64,
    /// Time in nanoseconds, only of the first packet of a block.
    pub(crate) told: Option<i128>,
    /// Nanoseconds that are not to be played, negative ones at the start.
    pub(crate) discarded: i64,
}

/// A block of any track, for those who copy it.
#[derive(Debug, Clone)]
#[cfg_attr(not(feature = "repair"), expect(dead_code, reason = "only a repair copies blocks"))]
pub(crate) struct BlockPlace {
    /// With everything that belongs to it.
    pub(crate) place: Range<u64>,
    pub(crate) track: u64,
    pub(crate) ticks: i64,
    /// Place of its time, which counts from the start of the cluster.
    pub(crate) time_offset: u64,
    /// Whether playing can start there.
    pub(crate) is_key: bool,
}

/// What was passed over.
#[derive(Debug)]
#[cfg_attr(
    not(feature = "repair"),
    expect(dead_code, reason = "only a repair looks at the parts")
)]
pub(crate) enum Step {
    Cluster,
    Block(BlockPlace),
    /// An element beside the clusters.
    Top(Element),
    Other,
    End,
}

/// A frame with the time of its sound in samples.
#[derive(Debug, Clone, Copy)]
struct Placed {
    frame: Frame,
    time: i64,
    duration: Option<u32>,
    trim: Trim,
}

/// A place in the file and all that has to be known to go on from there.
#[derive(Debug, Clone)]
struct Walk {
    position: u64,
    cluster_end: Option<u64>,
    /// The end that the cluster tells, be it right or not.
    told_end: Option<u64>,
    /// Start of the last block or cluster.
    last: Option<u64>,
    /// Where reading went on behind the last damage.
    recovered: u64,
    cluster_time: u64,
    /// Packets of the last block that were not handed out yet.
    frames: VecDeque<Frame>,
    clocks: Vec<Clock>,
}

#[derive(Debug)]
pub(crate) struct MatroskaDemuxer<'a> {
    input: Input<'a>,
    tracks: Vec<Track>,
    streams: Vec<Stream>,
    walk: Walk,
    /// Walks that stand at the start of clusters, up to the last one that was reached. Times in the file are rounded, so exact ones can only be counted from its start.
    index: Vec<Walk>,
    scale: u64,
    /// End of the segment, or of the file when that comes first.
    end: u64,
    /// Bytes of the segment that are not in the file.
    missing: u64,
    /// Everything in the clusters is sound, so that comparing their checksums reads nothing in vain.
    is_only_sound: bool,
    /// The last cluster whose checksum was compared.
    checked: u64,
    problems: Problems,
    head: Head,
    /// Numbers of tracks that nothing describes, whose blocks are passed over.
    #[cfg(feature = "repair")]
    undescribed: Vec<u64>,
    /// Whether the last damage was that of a cluster with fewer bytes than it tells.
    has_lost_bytes: bool,
}

/// What precedes the clusters.
#[derive(Debug, Default)]
#[cfg_attr(not(feature = "repair"), expect(dead_code, reason = "only a repair copies it"))]
struct Head {
    is_webm: bool,
    /// All that could be read.
    elements: Vec<Element>,
    /// Numbers of the tracks with pictures.
    videos: Vec<u64>,
    /// In ticks, 0 when it is not known.
    duration: f64,
}

/// Lengths of the pieces of a packet, none longer than `most`.
fn cut(bytes: u64, most: u64) -> impl Iterator<Item = u64> {
    let whole = bytes / most;
    let rest = bytes % most;
    let last = (rest > 0 || whole == 0).then_some(rest);
    (0..whole).map(move |_| most).chain(last)
}

impl MatroskaDemuxer<'_> {
    /// Goes to the next packet of sound without reading it.
    fn advance(&mut self) -> Result<Option<Placed>> {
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
        let element = match Element::read(&mut self.input, position..self.end) {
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
        if limit.is_none()
            && element
                .end()
                .is_some_and(|end| end > self.end && end <= self.input.size())
        {
            self.widen();
        }
        let Some(end) = element.end().filter(|&end| end <= limit.unwrap_or(self.end)) else {
            return Err(self.recover(position, wrong("an element of Matroska is longer than its place"))?);
        };
        let mut step = Step::Other;
        match element.id {
            TIMESTAMP => match element.uint(&mut self.input) {
                Ok(time) => self.walk.cluster_time = time,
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

    /// The size of the segment is too small.
    fn widen(&mut self) {
        let error = Error::damaged("the segment is longer than the file tells", self.end);
        self.problems.push(Problem::of_container(&error));
        self.end = self.input.size();
    }

    /// The end of the file, which may come too early.
    fn finish(&mut self) -> Result<Step> {
        if std::mem::take(&mut self.missing) > 0 {
            return Err(Error::truncated("the rest of the file is missing", self.end));
        }
        Ok(Step::End)
    }

    fn enter(&mut self, cluster: Element) -> Result<()> {
        if self.index.last().is_none_or(|last| last.position < cluster.start) {
            self.index.push(self.walk.clone());
        }
        let end = cluster.end().filter(|&end| end <= self.end);
        if let Some(end) = end.filter(|_| self.is_only_sound && self.checked < cluster.start) {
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
        let mut told = Some(ticks * i128::from(self.scale));
        let mut offset = block.body + found.header_bytes;
        let most = self.walk.clocks.get(stream).and_then(|clock| clock.timing.most_bytes());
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
        let len = frame.bytes.min(Timing::BYTES as u64) as usize;
        let start = self.input.up_to(frame.offset, len)?;
        let bytes = frame.bytes + stream.prefix.len() as u64;
        let duration = if stream.prefix.is_empty() {
            clock.timing.duration(start, bytes)
        } else {
            clock.timing.duration(&[&stream.prefix[..], start].concat(), bytes)
        };
        let told = frame.told.map(|told| stream.samples(told));
        let samples = i64::from(duration.unwrap_or(0));
        let expected = clock.next.or(told).unwrap_or(0);
        let rounding = stream.samples(2 * scale).saturating_add(1);
        let gap = told.map_or(0, |told| told.saturating_sub(expected));
        // The time of a broken packet is not believed, the next good one tells a gap as well.
        let is_broken = duration.is_none() && clock.next.is_some();
        let time = if !is_broken && gap > rounding.max(samples / 2) {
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
        // Nothing is known of the time after a packet that only prepares the next one.
        if !is_broken {
            clock.next = duration.filter(|&samples| samples > 0).map(|_| next);
        }
        let is_silent = std::mem::take(&mut clock.is_new) && clock.timing.needs_two_packets();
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
    fn go_to(&mut self, walk: Walk) {
        self.walk = walk;
        for clock in &mut self.walk.clocks {
            clock.is_new = true;
        }
    }
}

#[cfg(any(feature = "aac", feature = "ac3"))]
impl super::correction::SetOutput for MatroskaDemuxer<'_> {
    fn set_output(&mut self, index: usize, sample_rate: u32, channels: crate::samples::Channels) {
        let (Some(track), Some(stream)) = (self.tracks.get_mut(index), self.streams.get_mut(index)) else {
            return;
        };
        if track.codec == Codec::Aac {
            stream.factor = sample_rate / track.sample_rate.max(1);
        }
        (track.sample_rate, track.channels) = (sample_rate, channels);
        track.samples = track
            .samples
            .map(|samples| samples.saturating_mul(u64::from(stream.factor)));
    }
}

impl Demuxer for MatroskaDemuxer<'_> {
    fn format(&self) -> ContainerFormat {
        ContainerFormat::Matroska
    }

    fn source_size(&self) -> u64 {
        self.input.size()
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        let Some(placed) = self.advance()? else {
            return Ok(None);
        };
        let Placed {
            frame,
            time,
            duration,
            trim,
        } = placed;
        let limit = self.input.control().limits.max_packet_bytes as u64;
        if frame.bytes > limit {
            return Err(Error::damaged("a packet is longer than allowed", frame.offset));
        }
        let data = self.input.exactly(frame.offset, frame.bytes as usize, "a packet")?;
        let prefix = self.streams.get(frame.stream).map_or(&[][..], |stream| &stream.prefix);
        Ok(Some(Packet {
            track: frame.stream as u32,
            offset: frame.offset,
            time: Some(time),
            duration: duration.map(u64::from),
            trim,
            new_track: None,
            data: if prefix.is_empty() {
                Cow::Borrowed(data)
            } else {
                Cow::Owned([prefix, data].concat())
            },
        }))
    }

    fn seek(&mut self, track: u32, time: i64) -> Result<()> {
        let wanted = track as usize;
        let Some(stream) = self.streams.get(wanted) else {
            return Ok(());
        };
        let target = time
            .saturating_add(stream.delay)
            .saturating_add(stream.origin.unwrap_or(0));
        let known = self.index.partition_point(|walk| {
            let next = walk.clocks.get(wanted).and_then(|clock| clock.next);
            next.is_none_or(|next| next <= target)
        });
        let Some(start) = self.index.get(known.saturating_sub(1)).cloned() else {
            return Ok(());
        };
        self.walk = start;
        let missing = self.missing;
        let needs_two_packets = self
            .walk
            .clocks
            .get(wanted)
            .is_some_and(|clock| clock.timing.needs_two_packets());
        let mut last = self.walk.clone();
        let mut one_before = last.clone();
        loop {
            let before = self.walk.clone();
            match self.advance() {
                Ok(Some(placed)) if placed.frame.stream == wanted => {
                    if placed.time > time {
                        break;
                    }
                    one_before = std::mem::replace(&mut last, before);
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                // It is reported again when the packets are read.
                Err(error) if error.is_damage() => {}
                Err(error) => return Err(error),
            }
        }
        self.missing = missing;
        self.go_to(if needs_two_packets { one_before } else { last });
        Ok(())
    }

    fn take_problems(&mut self) -> Problems {
        std::mem::take(&mut self.problems)
    }
}
