//! Matroska and `WebM` (RFC 9559).

mod block;
pub(crate) mod chain;
pub(crate) mod checksums;
mod cues;
pub(crate) mod ebml;
#[cfg(any(feature = "repair", feature = "tags"))]
pub(crate) mod encode;
#[cfg(feature = "repair")]
pub(crate) mod headless;
pub(crate) mod ids;
mod open;
pub(crate) mod packing;
mod recovery;
#[cfg(feature = "repair")]
mod remains;
#[cfg(feature = "cut")]
mod statistics;
mod times;
mod timing;
mod tracks;
mod walk;
#[cfg(feature = "wavpack")]
mod wavpack;
#[cfg(feature = "repair")]
mod writer;

use alloc::{borrow::Cow, collections::VecDeque, vec::Vec};
use core::{ops::Range, time::Duration};

use self::{cues::Cue, ebml::Element, packing::Packing, timing::Timing};
#[cfg(feature = "repair")]
pub(crate) use self::{
    timing::Timing as PacketTiming,
    writer::{Content, SegmentWriter},
};
use super::{ContainerFormat, Demuxer, StatedLength};
use crate::{
    error::{Error, Result},
    input::Input,
    media::{Codec, Packet, Track, Trim},
    problem::Problems,
};

const NANOSECONDS: i128 = 1_000_000_000;
/// How far reading goes ahead or back in a stream that only goes forward, for something that may be wrong. Half of what such a source keeps.
const STREAM_REACH: u64 = 1 << 22;
/// Longer than any block, so that a wrong size does not swallow the rest of a stream.
const STREAM_BLOCK_BYTES: u64 = 1 << 26;

/// What does not change of a track while its packets are read.
#[derive(Debug)]
pub(crate) struct Stream {
    pub(crate) number: u64,
    /// Of the coded sound.
    pub(crate) sample_rate: u32,
    pub(crate) packing: Packing,
    /// Samples in front of the start that are not to be played.
    delay: i64,
    /// The same in nanoseconds.
    told_delay: i128,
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

    /// Counts the delay at the sample rate, and returns the samples to be played of a file that lasts so many nanoseconds.
    fn start(&mut self, nanoseconds: i128) -> Option<u64> {
        self.delay = self.samples(self.told_delay);
        let samples = self.samples(nanoseconds).saturating_sub(self.delay);
        u64::try_from(samples).ok().filter(|&samples| samples > 0)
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
    steps: Steps,
    /// Time of the last block in ticks, as the file tells it.
    told: Option<i64>,
    /// Ticks between the last two blocks.
    told_step: i64,
}

/// How long the packets of a track are.
#[derive(Debug, Clone, Copy)]
enum Steps {
    Unknown,
    /// All of them last so many samples, and only whole ones are missing.
    Even(i64),
    Uneven,
}

impl Clock {
    /// Looks at the length of a packet and at the gap in front of it.
    fn note(&mut self, samples: i64, gap: i64) {
        self.steps = match self.steps {
            Steps::Unknown if samples > 0 => Steps::Even(samples),
            Steps::Even(step) if step == samples && gap % step == 0 => Steps::Even(step),
            _ => Steps::Uneven,
        };
    }

    const fn step(&self) -> Option<i64> {
        match self.steps {
            Steps::Even(step) => Some(step),
            Steps::Unknown | Steps::Uneven => None,
        }
    }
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
    /// No block was seen since the cluster told its time, or since damage in which the start of another cluster may have been.
    is_time_new: bool,
    /// The cluster told its time, which may be lost after damage.
    has_told_time: bool,
    /// Up to here the time of the cluster was compared with that of the next one.
    compared: u64,
    /// Packets of the last block that were not handed out yet.
    frames: VecDeque<Frame>,
    clocks: Vec<Clock>,
    /// Its times are counted from the start of the file, and not taken from the table of times.
    is_counted: bool,
}

#[derive(Debug)]
pub(crate) struct MatroskaDemuxer<'a> {
    input: Input<'a>,
    tracks: Vec<Track>,
    streams: Vec<Stream>,
    walk: Walk,
    /// Walks that stand at the start of clusters, up to the last one that was reached. Times in the file are rounded, so exact ones can only be counted from its start.
    index: Vec<Walk>,
    /// The table of times, `None` as long as nobody needed it.
    cues: Option<Vec<Cue>>,
    /// How far a place has to be away before the table is used.
    far: u64,
    scale: u64,
    /// Where the body of the segment starts.
    segment: u64,
    /// End of the segment, or of the file when that comes first.
    end: u64,
    /// Bytes of the segment that are not in the file.
    missing: u64,
    /// The source only goes forward, and its end was not known when it was opened.
    is_stream: bool,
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
    /// The last packet when it was compressed, `None` when it was damaged.
    unpacked: Option<Vec<u8>>,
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
    /// Whether the file tells one at all, be it zero.
    has_duration: bool,
    /// There is a table of times, or was one behind the sound that was read.
    has_cues: bool,
    /// The segment tells its size, as programs write it when they finish a file.
    has_size: bool,
}

/// Bytes up to the end that a segment tells, `u64::MAX` when it tells none.
const fn missing_behind(told_end: u64, end: u64) -> u64 {
    if told_end == u64::MAX {
        0
    } else {
        told_end.saturating_sub(end)
    }
}

/// The whole packet, `None` when it is damaged.
fn unpack(input: &mut Input<'_>, packing: &Packing, frame: Frame) -> Result<Option<Vec<u8>>> {
    let limit = input.control().limits.max_packet_bytes;
    if frame.bytes > limit as u64 {
        return Ok(None);
    }
    let cancel = input.control().cancel.clone();
    let data = input.up_to(frame.offset, frame.bytes as usize)?;
    Ok(packing.unpack(data, limit, &cancel)?.map(Cow::into_owned))
}

#[cfg(any(feature = "aac", feature = "ac3", feature = "mp3"))]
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

    #[cfg(feature = "mp3")]
    fn set_frames(&mut self, index: usize, frame: crate::codecs::mpeg::header::FrameHeader) {
        let (Some(track), Some(stream)) = (self.tracks.get_mut(index), self.streams.get_mut(index)) else {
            return;
        };
        stream.sample_rate = frame.sample_rate();
        stream.origin = None;
        track.time_base = crate::media::TimeBase::of_samples(stream.sample_rate);
        (track.sample_rate, track.channels) = (stream.sample_rate, frame.channels());
        track.samples = stream.start((self.head.duration * self.scale as f64) as i128);
        // Everything but the first place was counted at the wrong rate.
        self.index.truncate(1);
        if let Some(first) = self.index.first().cloned() {
            self.go_to(first);
        }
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
        let packing = self.streams.get(frame.stream).map(|stream| &stream.packing);
        let data = match packing {
            Some(Packing::Zlib) => {
                let data = self.unpacked.take();
                let what = "a compressed packet is damaged";
                Cow::Owned(data.ok_or_else(|| Error::damaged(what, frame.offset))?)
            }
            Some(Packing::LeftOut(prefix)) => {
                let data = self.input.exactly(frame.offset, frame.bytes as usize, "a packet")?;
                Cow::Owned([prefix, data].concat())
            }
            #[cfg(feature = "wavpack")]
            Some(packing @ Packing::WavPack(_)) => {
                let data = unpack(&mut self.input, packing, frame)?;
                Cow::Owned(data.ok_or_else(|| Error::damaged("a packet of WavPack is damaged", frame.offset))?)
            }
            Some(Packing::Plain) | None => {
                Cow::Borrowed(self.input.exactly(frame.offset, frame.bytes as usize, "a packet")?)
            }
        };
        Ok(Some(Packet {
            track: frame.stream as u32,
            offset: frame.offset,
            time: Some(time),
            duration: duration.map(u64::from),
            trim,
            new_track: None,
            data,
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
        self.walk = start.clone();
        let (missing, end) = (self.missing, self.end);
        let near = self.walk_near(wanted, target)?;
        self.missing = missing;
        self.walk = near.unwrap_or(start);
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
                    one_before = core::mem::replace(&mut last, before);
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                // It is reported again when the packets are read.
                Err(error) if error.is_damage() => {}
                Err(error) => return Err(error),
            }
        }
        // The end of a stream may only be known since this walk.
        self.missing = missing.max(missing_behind(end, self.end));
        self.go_to(if needs_two_packets { one_before } else { last });
        Ok(())
    }

    fn stated_length(&self) -> StatedLength {
        let of_ticks = |ticks: f64| Duration::try_from_secs_f64(ticks * self.scale as f64 / NANOSECONDS as f64).ok();
        let Head {
            has_duration,
            has_cues,
            has_size,
            ..
        } = self.head;
        match of_ticks(self.head.duration).filter(|duration| !duration.is_zero()) {
            Some(told) if !has_size && !has_cues => StatedLength::Expected {
                told,
                reached: of_ticks(self.walk.cluster_time as f64).unwrap_or(told),
            },
            Some(told) => StatedLength::Told(told),
            // Whoever wrote the table at the end has finished the file.
            None if !has_duration && has_cues => StatedLength::Unneeded,
            None => StatedLength::Missing,
        }
    }

    fn take_problems(&mut self) -> Problems {
        core::mem::take(&mut self.problems)
    }
}
