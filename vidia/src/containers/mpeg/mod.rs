//! Transport and program streams of MPEG: both cut PES packets into pieces and mix those of several streams, and neither
//! has an index, so times are looked for by reading at the right place.

mod announced;
#[cfg(all(feature = "convert", feature = "mpegts"))]
mod languages;
mod pes;
#[cfg(feature = "mpegps")]
mod ps;
#[cfg(feature = "rewrite")]
mod sound;
mod stream;
#[cfg(feature = "mpegts")]
mod ts;
#[cfg(feature = "rewrite")]
mod writer;

use std::{
    collections::{BTreeMap, VecDeque},
    time::Duration,
};

use announced::Announcements;
use stream::{Item, Kind, Stream};

use super::Demuxer;
use crate::{
    error::{Error, Result},
    limits::{Cancel, Limits},
    media::{AudioCodec, MediaInfo, Orientation, Packet, TimeBase, Track, TrackKind, VideoTrack},
};

const TICKS_PER_SECOND: u32 = 90_000;
/// How much is read at least to find the streams, and at most to find the sizes of their pictures.
const PROBE_BYTES: usize = 1 << 20;
const MAX_PROBE_BYTES: usize = 16 << 20;
/// How much is read at the end to find the last time.
const TAIL_BYTES: usize = 2 << 20;
/// Packets a second from which on the last one is taken to last as long as the others.
const LEAST_RATE: f64 = 1.0;
const LEAST_VIDEO_RATE: f64 = 0.1;
/// Times go up and down by the order of the pictures, so a seek reads on until it is past the wanted one by this much.
const SEEK_MARGIN: i64 = TICKS_PER_SECOND as i64;
const FIRST_STEP_BACK: usize = 1 << 20;

/// A part of a PES packet.
#[derive(Debug)]
struct Piece<'a> {
    stream: u32,
    /// A PES packet begins with it.
    is_start: bool,
    data: &'a [u8],
    /// Position of `data` in the file.
    offset: u64,
    /// Where reading has to start to get this piece.
    restart: u64,
    /// Something in front of it is missing.
    follows_gap: bool,
    /// The header in front of it is damaged; it begins with a start code of the video.
    is_headless: bool,
}

trait Layer<'a> {
    fn boxed_clone(&self) -> Box<dyn Layer<'a> + Send + 'a>;

    /// `None` at the end of the file. After an error it goes on with whatever can be read next.
    fn next(&mut self) -> Option<Result<Piece<'a>>>;

    /// Streams known so far in the order they were announced.
    fn streams(&self) -> Vec<(u32, Kind)>;

    fn position(&self) -> usize;

    /// Writes a new file of this kind.
    #[cfg(feature = "rewrite")]
    fn writer(&self, dropped: &[u32]) -> Box<dyn writer::Writer + Send>;

    /// What the file says about the language of a stream.
    #[cfg(feature = "convert")]
    fn language(&self, _stream: u32) -> Option<super::convert::Language> {
        None
    }

    /// Goes on with the first packet at or shortly behind this position.
    fn go_to(&mut self, position: usize);
}

/// Demuxer of MPEG-TS and MPEG-PS.
#[derive(Clone)]
pub struct MpegDemuxer<'a> {
    layer: Box<dyn Layer<'a> + Send + 'a>,
    length: usize,
    limits: Limits,
    cancel: Cancel,
    info: MediaInfo,
    streams: BTreeMap<u32, Stream>,
    ready: VecDeque<Result<Item<'a>>>,
    /// First time of the file, which all times are relative to.
    origin: i64,
    /// The one stream read after a seek.
    only: Option<u32>,
    is_finished: bool,
    /// Track of the packet read last.
    #[cfg(feature = "rewrite")]
    last_track: u32,
    /// When it is over, if its sound tells.
    #[cfg(feature = "rewrite")]
    last_end: Option<i64>,
    /// Tracks of sound whose frames are known.
    #[cfg(feature = "rewrite")]
    framed: BTreeMap<u32, crate::codecs::sound::headers::Frame>,
    /// Where the first frame of the packet read last begins.
    #[cfg(feature = "rewrite")]
    last_start: Option<u32>,
    /// Bytes of whole frames in the packet read last, when it is sound whose end is missing.
    #[cfg(feature = "rewrite")]
    last_whole: Option<u32>,
}

/// Times of a stream in a stretch of the file.
#[derive(Debug, Default)]
struct Clock {
    earliest: Option<i64>,
    latest: Option<i64>,
    /// End of the sound in the packet with that time, when its frames can be counted.
    end: Option<i64>,
    packets: u64,
    /// Number and decoding time of the first and of the last packet with a time.
    first: Option<(u64, i64)>,
    last: Option<(u64, i64)>,
    announcements: Announcements,
    /// Packets that are nothing but frames of MPEG sound.
    #[cfg(feature = "rewrite")]
    with_sound: u64,
}

impl Clock {
    fn observe(&mut self, packet: &Packet<'_>) {
        self.packets += 1;
        #[cfg(feature = "rewrite")]
        {
            self.with_sound += u64::from(sound::is_mpeg_sound(&packet.data));
        }
        let Some(pts) = packet.pts else { return };
        self.earliest = Some(self.earliest.map_or(pts, |time| time.min(pts)));
        self.latest = Some(self.latest.map_or(pts, |time| time.max(pts)));
        self.last = Some((self.packets, packet.dts.unwrap_or(pts)));
        self.first = self.first.or(self.last);
    }

    /// The last packet of sound often has fewer frames than the others.
    #[cfg(feature = "rewrite")]
    fn observe_end(&mut self, packet: &Packet<'_>, codec: AudioCodec) {
        let Some(pts) = packet.pts.filter(|&pts| self.latest == Some(pts)) else {
            return;
        };
        let kind = TrackKind::Audio {
            codec,
            sample_rate: 0,
            channels: 0,
        };
        let frames = sound::Frames::of(&kind, &packet.data, None);
        self.end = frames.and_then(|frames| pts.checked_add(frames.duration()));
    }

    /// Whether the stream is sound although the tables do not say so, as in Blu-ray files with MPEG sound.
    #[cfg(feature = "rewrite")]
    const fn is_sound(&self) -> bool {
        self.packets > 0 && self.with_sound == self.packets
    }

    #[cfg(not(feature = "rewrite"))]
    #[expect(clippy::unused_self, reason = "the same interface as with sound")]
    const fn is_sound(&self) -> bool {
        false
    }

    /// Packets for each second.
    fn rate(&self) -> Option<f64> {
        let ((first, begin), (last, end)) = self.first.zip(self.last)?;
        let ticks = end.checked_sub(begin).filter(|&ticks| ticks > 0)?;
        Some((last - first) as f64 * f64::from(TICKS_PER_SECOND) / ticks as f64)
    }
}

impl<'a> MpegDemuxer<'a> {
    #[cfg(feature = "mpegts")]
    pub fn transport_stream(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Result<Self> {
        Self::new(
            Box::new(ts::TransportLayer::new(data, cancel)?),
            data.len(),
            limits,
            cancel,
        )
    }

    #[cfg(feature = "mpegps")]
    pub fn program_stream(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Result<Self> {
        Self::new(
            Box::new(ps::ProgramLayer::new(data, cancel)),
            data.len(),
            limits,
            cancel,
        )
    }

    fn new(layer: Box<dyn Layer<'a> + Send + 'a>, length: usize, limits: Limits, cancel: &Cancel) -> Result<Self> {
        let mut demuxer = Self {
            layer,
            length,
            limits,
            cancel: cancel.clone(),
            info: MediaInfo::default(),
            streams: BTreeMap::new(),
            ready: VecDeque::new(),
            origin: 0,
            only: None,
            is_finished: false,
            #[cfg(feature = "rewrite")]
            last_track: 0,
            #[cfg(feature = "rewrite")]
            last_end: None,
            #[cfg(feature = "rewrite")]
            framed: BTreeMap::new(),
            #[cfg(feature = "rewrite")]
            last_start: None,
            #[cfg(feature = "rewrite")]
            last_whole: None,
        };
        let clocks = demuxer.probe();
        let known = demuxer.layer.streams();
        if known.is_empty() {
            return Err(Error::Malformed {
                what: "MPEG stream: no table of streams and no packets",
                offset: 0,
            });
        }
        // sound may run on a clock of its own in broken recordings
        let videos = known.iter().filter(|(_, kind)| matches!(kind, Kind::Video(_)));
        let video_start = videos.filter_map(|(id, _)| clocks.get(id)?.earliest).min();
        let earliest = clocks.values().filter_map(|clock| clock.earliest).min();
        demuxer.origin = video_start.or(earliest).unwrap_or(0);
        let ends = demuxer.read_tail();
        for (id, kind) in known {
            let size = demuxer.streams.get(&id).and_then(|stream| stream.size);
            let rate = clocks.get(&id).and_then(Clock::rate);
            let sound_track = |codec: AudioCodec| {
                let announced = clocks.get(&id).and_then(|clock| clock.announcements.most_frequent());
                TrackKind::Audio {
                    codec,
                    sample_rate: announced.map_or(0, |announced| announced.rate),
                    channels: announced.map_or(0, |announced| announced.channels),
                }
            };
            let track_kind = match kind {
                Kind::Video(codec) => {
                    let (width, height) = size.unwrap_or_default();
                    TrackKind::Video(VideoTrack {
                        codec,
                        width,
                        height,
                        orientation: Orientation::UPRIGHT,
                        pixel_aspect: None,
                        color: Default::default(),
                        hdr: Default::default(),
                        scanning: None,
                    })
                }
                Kind::Audio(codec) => sound_track(codec),
                Kind::Other if clocks.get(&id).is_some_and(Clock::is_sound) => sound_track(AudioCodec::Other),
                Kind::Other => TrackKind::Other,
            };
            // subtitles come so rarely that the time between them tells nothing
            let lowest_rate = if matches!(kind, Kind::Video(_)) {
                LEAST_VIDEO_RATE
            } else {
                LEAST_RATE
            };
            let end = ends.get(&id).and_then(|clock| {
                let last_packet = rate.filter(|&rate| rate >= lowest_rate).map_or(0.0, f64::recip);
                let usual = |latest: i64| latest + (last_packet * f64::from(TICKS_PER_SECOND)).round() as i64;
                clock.end.or_else(|| clock.latest.map(usual))
            });
            let ticks = end.map(|end| end - demuxer.origin).filter(|&ticks| ticks > 0);
            let seconds = ticks.map(|ticks| ticks as f64 / f64::from(TICKS_PER_SECOND));
            demuxer.info.tracks.push(Track {
                id,
                kind: track_kind,
                time_base: TimeBase::new(1, TICKS_PER_SECOND),
                duration: seconds.map(Duration::from_secs_f64),
                packet_count: None,
                byte_count: None,
                nominal_frame_rate: rate.filter(|_| matches!(kind, Kind::Video(_))),
                codec_config: Vec::new(),
            });
        }
        demuxer.info.duration = demuxer.info.tracks.iter().filter_map(|track| track.duration).max();
        demuxer.rewind();
        Ok(demuxer)
    }

    #[cfg(feature = "rewrite")]
    fn remember(&mut self, packet: &Packet<'_>, is_cut: bool) {
        self.last_track = packet.track;
        let mut tracks = self.info.tracks.iter();
        let track = tracks.find(|track| track.id == packet.track);
        let known = self.framed.get(&packet.track).copied();
        let frames = track.and_then(|track| sound::Frames::of(&track.kind, &packet.data, known));
        if let Some(frames) = &frames {
            self.framed.entry(packet.track).or_insert(frames.first);
        }
        let is_sound = track.is_some_and(|track| matches!(track.kind, TrackKind::Audio { .. }));
        let whole = || {
            frames
                .as_ref()
                .map_or(0, |frames| frames.whole(packet.data.len()) as u32)
        };
        self.last_whole = (is_cut && is_sound).then(whole);
        self.last_start = frames.as_ref().map(|frames| frames.first_start() as u32);
        self.last_end = frames.and_then(|frames| packet.pts?.checked_add(frames.duration()));
    }

    fn start_at(&mut self, position: usize) {
        self.layer.go_to(position);
        self.ready.clear();
        self.is_finished = false;
        for stream in self.streams.values_mut() {
            stream.clear();
        }
    }

    /// Reads one more piece; packets that are complete with it go to `ready`.
    fn advance(&mut self) {
        let Some(piece) = self.layer.next() else {
            self.is_finished = true;
            let end = self.length as u64;
            for stream in self.streams.values_mut() {
                stream.finish(end, &mut self.ready);
            }
            // all streams end together, which is one error
            let mut is_cut = false;
            self.ready.retain(|item| {
                let is_end = matches!(item, Err(Error::Truncated { offset, .. }) if *offset == end);
                !is_end || !std::mem::replace(&mut is_cut, true)
            });
            return;
        };
        let piece = match piece {
            Ok(piece) => piece,
            Err(error) => {
                self.ready.push_back(Err(error));
                return;
            }
        };
        if self.only.is_some_and(|only| only != piece.stream) {
            return;
        }
        if !self.streams.contains_key(&piece.stream) {
            // what turns up after the tracks were listed belongs to none of them
            if !self.info.tracks.is_empty() {
                return;
            }
            let kinds = self.layer.streams();
            let Some(&(id, kind)) = kinds.iter().find(|(id, _)| *id == piece.stream) else {
                return;
            };
            self.streams.insert(id, Stream::new(id, kind));
        }
        if let Some(stream) = self.streams.get_mut(&piece.stream) {
            stream.add(&piece, &self.limits, &mut self.ready);
        }
    }

    fn observe_ready(&mut self, clocks: &mut BTreeMap<u32, Clock>) {
        for Item { packet, .. } in self.ready.drain(..).flatten() {
            let clock = clocks.entry(packet.track).or_default();
            clock.observe(&packet);
            let kind = self.streams.get(&packet.track).map(|stream| stream.kind);
            let codec = match kind {
                Some(Kind::Audio(codec)) => codec,
                Some(Kind::Other) => AudioCodec::Other,
                Some(Kind::Video(_)) | None => continue,
            };
            #[cfg(feature = "rewrite")]
            clock.observe_end(&packet, codec);
            clock
                .announcements
                .observe(codec, pes::private_number(packet.track), &packet.data);
        }
    }

    fn probe(&mut self) -> BTreeMap<u32, Clock> {
        // cut recordings have packets in front of the first table, which can be read once it is known
        while !self.is_finished && self.layer.position() < MAX_PROBE_BYTES && self.layer.streams().is_empty() {
            self.advance();
        }
        self.streams.clear();
        self.start_at(0);
        let mut clocks = BTreeMap::<u32, Clock>::new();
        while !self.is_finished && self.layer.position() < MAX_PROBE_BYTES {
            // the first picture may be larger than what is read at least
            let is_known = |(id, stream): (&u32, &Stream)| {
                let has_time = clocks.get(id).is_some_and(|clock| clock.earliest.is_some());
                !matches!(stream.kind, Kind::Video(_)) || (stream.size.is_some() && has_time)
            };
            if self.layer.position() >= PROBE_BYTES && self.streams.iter().all(is_known) {
                break;
            }
            self.advance();
            self.observe_ready(&mut clocks);
        }
        clocks
    }

    fn read_tail(&mut self) -> BTreeMap<u32, Clock> {
        let mut clocks = BTreeMap::new();
        self.start_at(self.length.saturating_sub(TAIL_BYTES));
        while !self.is_finished {
            self.advance();
            self.observe_ready(&mut clocks);
        }
        clocks
    }

    /// Reads from `position` and returns the last place before `limit` where decoding can start at or before the time.
    fn find_start(&mut self, position: usize, limit: usize, time: i64) -> Option<u64> {
        self.start_at(position);
        let mut found = None;
        while !self.is_finished && self.layer.position() < limit && !self.cancel.is_cancelled() {
            self.advance();
            for item in self.ready.drain(..).flatten() {
                let Some(pts) = item.packet.pts else { continue };
                if pts > time.saturating_add(SEEK_MARGIN) {
                    return found;
                }
                if pts <= time {
                    found = item.restart.or(found);
                }
            }
        }
        found
    }

    /// Place in the file near this time as if all seconds were equally large.
    fn guess(&self, pts: i64) -> usize {
        let seconds = self.info.duration.map_or(0.0, |duration| duration.as_secs_f64());
        let part = pts as f64 / f64::from(TICKS_PER_SECOND) / seconds;
        if part.is_finite() {
            (self.length as f64 * part.clamp(0.0, 1.0)) as usize
        } else {
            0
        }
    }
}

impl<'a> Clone for Box<dyn Layer<'a> + Send + 'a> {
    fn clone(&self) -> Self {
        (**self).boxed_clone()
    }
}

impl<'a> Demuxer<'a> for MpegDemuxer<'a> {
    fn boxed_clone(&self) -> Box<dyn Demuxer<'a> + Send + 'a> {
        Box::new(self.clone())
    }

    fn info(&self) -> &MediaInfo {
        &self.info
    }

    fn structure_errors(&self) -> &[Error] {
        &[]
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'a>>> {
        loop {
            if let Some(item) = self.ready.pop_front() {
                let item = item?;
                let mut packet = item.packet;
                packet.pts = packet.pts.map(|time| time - self.origin);
                packet.dts = packet.dts.map(|time| time - self.origin);
                #[cfg(feature = "rewrite")]
                self.remember(&packet, item.is_cut);
                return Ok(Some(packet));
            }
            if self.is_finished {
                return Ok(None);
            }
            self.cancel.check()?;
            self.advance();
        }
    }

    fn rewind(&mut self) {
        self.only = None;
        for stream in self.streams.values_mut() {
            stream.last_time = Some(self.origin);
        }
        self.start_at(0);
    }

    fn seek(&mut self, track: u32, pts: i64) -> Result<()> {
        self.rewind();
        self.only = Some(track);
        let time = pts.saturating_add(self.origin);
        let guess = self.guess(pts);
        let mut limit = self.length;
        let mut step = FIRST_STEP_BACK;
        let mut from = guess.saturating_sub(step);
        let start = loop {
            self.cancel.check()?;
            if let Some(start) = self.find_start(from, limit, time) {
                break start;
            }
            if from == 0 {
                break 0;
            }
            // packets that began before the end of the last stretch need some bytes behind it
            limit = from.saturating_add(FIRST_STEP_BACK).min(self.length);
            step = step.saturating_mul(2);
            from = guess.saturating_sub(step);
        };
        self.start_at(start as usize);
        Ok(())
    }
}

#[cfg(feature = "rewrite")]
struct PacketWriter {
    layer: Box<dyn writer::Writer + Send>,
    output: super::Output<'static>,
    streams: BTreeMap<u32, TrackKind>,
    /// Pictures tell the clock, and without any everything does.
    has_video: bool,
    /// Added to the times, so that they stay near those of the old file.
    origin: i64,
    /// Nothing but tables so far.
    is_empty: bool,
    times: super::rewrite::RisingTimes,
    /// Tracks whose new part has begun, but without a frame so far.
    joints: std::collections::BTreeSet<u32>,
    /// Whether the last frame of a track was left out, whose rest may fill the next packet. Of those that have frames.
    is_cut_off: BTreeMap<u32, bool>,
}

#[cfg(feature = "rewrite")]
impl<'a> super::rewrite::Writer<'a> for PacketWriter {
    fn add(&mut self, mut packet: super::rewrite::NewPacket<'a>) -> Result<()> {
        self.times.correct(&mut packet);
        let (Some(kind), Some((&pes_stream, places))) =
            (self.streams.get(&packet.track), packet.details.extras.split_first())
        else {
            return Ok(());
        };
        let Some((whole, start)) = places.split_first_chunk() else {
            return Ok(());
        };
        let whole = u32::from_be_bytes(*whole) as usize;
        let start = start.first_chunk().map(|start| u32::from_be_bytes(*start) as usize);
        let is_video = matches!(kind, TrackKind::Video(_));
        let mut data = packet.data;
        if whole < data.len() {
            data.to_mut().truncate(whole);
        }
        // sound that cannot be cut keeps its time
        let mut earlier = if is_video { 0 } else { packet.unwanted.0 };
        let is_joint = packet.is_spliced || self.joints.contains(&packet.track);
        if start.is_none() && (self.is_cut_off.get(&packet.track)).is_some_and(|&is_cut_off| is_cut_off || is_joint) {
            data = Vec::new().into();
        } else if start.is_some() {
            self.is_cut_off.insert(packet.track, false);
        }
        if (packet.unwanted != (0, 0) || is_joint)
            && let Some(frames) = start.and_then(|start| sound::Frames::beginning_at(kind, &data, start))
        {
            let (kept, later) = frames.trim(packet.unwanted, data.len(), is_joint);
            self.is_cut_off.insert(packet.track, kept.end < data.len());
            data = frames.piece(&data, kept).into();
            earlier -= later;
        }
        if data.is_empty() {
            if is_joint {
                self.joints.insert(packet.track);
            }
            return Ok(());
        }
        self.joints.remove(&packet.track);
        let original = |time: Option<i64>| time.map(|time| time - earlier + self.origin);
        let times = pes::Times {
            pts: original(packet.pts),
            dts: original(packet.dts),
        };
        if let Some(time) = times.dts.filter(|_| is_video || !self.has_video) {
            self.layer.write_clock(&mut self.output, writer::clock_before(time));
        }
        self.layer
            .write_packet(&mut self.output, packet.track, pes_stream, times, &data);
        self.is_empty = false;
        Ok(())
    }

    fn finished_part(&mut self) -> Option<super::Output<'a>> {
        let is_large = self.output.len() >= super::rewrite::PART_BYTES;
        is_large.then(|| std::mem::replace(&mut self.output, super::Output::new(&[])))
    }

    fn finish(mut self: Box<Self>) -> Result<super::Output<'a>> {
        if self.is_empty {
            return Err(Error::Unsupported(
                "a part of the file without a whole packet".to_owned(),
            ));
        }
        self.layer.finish(&mut self.output);
        Ok(self.output)
    }
}

#[cfg(feature = "rewrite")]
impl<'a> super::rewrite::Rewrite<'a> for MpegDemuxer<'a> {
    #[cfg(feature = "edit")]
    fn begin_at(&mut self, begin: super::rewrite::Begin) -> Result<bool> {
        self.seek(begin.track, begin.pts)?;
        self.only = None;
        Ok(true)
    }

    fn writer(&self, changes: &super::rewrite::Changes) -> Result<super::rewrite::BoxedWriter<'a>> {
        let tracks = self.info.tracks.iter().filter(|track| changes.keeps(track.id));
        let streams: BTreeMap<_, _> = tracks.map(|track| (track.id, track.kind.clone())).collect();
        Ok(Box::new(PacketWriter {
            layer: self.layer.writer(&changes.dropped),
            output: super::Output::new(&[]),
            has_video: streams.values().any(|kind| matches!(kind, TrackKind::Video(_))),
            streams,
            origin: self.origin,
            is_empty: true,
            times: super::rewrite::RisingTimes::default(),
            joints: std::collections::BTreeSet::new(),
            is_cut_off: BTreeMap::new(),
        }))
    }

    /// The clock starts early enough for sound that begins before the first picture.
    #[cfg(feature = "edit")]
    fn abilities(&self, track: u32) -> super::rewrite::Abilities {
        super::rewrite::Abilities {
            first_time: -writer::DELAY / 2,
            cuts_sound: self.framed.contains_key(&track),
            splits_frames: self.framed.contains_key(&track),
            needs_times: true,
            takes_guesses: false,
        }
    }

    #[cfg(feature = "convert")]
    fn label(&self, track: u32) -> super::convert::Label {
        super::convert::Label {
            language: self.layer.language(track).unwrap_or_default(),
            name: String::new(),
        }
    }

    /// The mark of the stream in its packets, how many bytes of it are whole frames, and where the first frame of sound begins.
    fn last_details(&self) -> super::rewrite::Details {
        let mark = self.streams.get(&self.last_track).and_then(|stream| stream.pes_stream);
        super::rewrite::Details {
            end: self.last_end,
            extras: mark
                .into_iter()
                .chain(self.last_whole.unwrap_or(u32::MAX).to_be_bytes())
                .chain(self.last_start.into_iter().flat_map(u32::to_be_bytes))
                .collect(),
        }
    }
}
