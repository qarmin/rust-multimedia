//! Ogg (RFC 3533) with Theora, VP8 and the `DirectShow` formats of OGM files. In a chained file the streams of each link
//! continue the tracks of the first one.

#[cfg(feature = "convert")]
mod account;
mod link;
mod page;
#[cfg(feature = "repair")]
mod recovery;
mod stream;
#[cfg(feature = "rewrite")]
mod writer;

use std::{borrow::Cow, collections::VecDeque, sync::Arc, time::Duration};

use link::{Link, Start};
use memchr::memmem;
use page::{CAPTURE, Condition, Correction, Page, Part};
use stream::Mapping;

use super::Demuxer;
use crate::{
    error::{Error, Result},
    limits::{Cancel, Limits},
    media::{MediaInfo, Packet, TimeBase, Track, TrackKind},
    search::occurrences,
};

/// How far from the end the last page of a stream is looked for.
const TAIL_BYTES: usize = 1 << 20;

/// A packet that goes on on the next page.
#[derive(Debug, Clone)]
struct Unfinished<'a> {
    data: Cow<'a, [u8]>,
    offset: usize,
    /// A page it lies on has a wrong checksum.
    is_damaged: bool,
}

#[derive(Debug, Clone)]
struct Logical<'a> {
    serial: u32,
    /// The track that the stream belongs to, or that it continues in a chained file.
    track: u32,
    mapping: Mapping,
    time_base: TimeBase,
    /// Settings that the next packet has to bring along.
    new_config: Option<Arc<Vec<u8>>>,
    /// Number the next page should have.
    next_page: Option<u32>,
    /// Time of the next packet.
    time: Option<i64>,
    unfinished: Option<Unfinished<'a>>,
    /// Position that the page gives for the last packet read.
    stated: Option<u64>,
    /// Pages are missing in front of the next packet.
    is_behind_gap: bool,
}

/// The name of the codec of a stream that is played.
fn codec_of(kind: &TrackKind) -> Option<String> {
    match kind {
        TrackKind::Video(video) => Some(video.codec.to_string()),
        TrackKind::Audio { codec, .. } => Some(codec.to_string()),
        TrackKind::Other => None,
    }
}

impl Logical<'_> {
    fn new(start: &Start, track: u32) -> Self {
        Self {
            serial: start.serial,
            track,
            mapping: start.header.mapping,
            time_base: start.header.time_base,
            new_config: None,
            next_page: None,
            time: Some(0),
            unfinished: None,
            stated: None,
            is_behind_gap: false,
        }
    }

    /// The pictures of the page are the next ones, whatever its number: GStreamer leaves one out where a new source begins.
    fn goes_on_with(&self, page: &Page<'_>) -> bool {
        let last = page.granule.and_then(|granule| self.mapping.time(granule));
        let most = self.time.map(|next| next.saturating_add(page.packets() as i64 - 1));
        let is_near = last.zip(most).is_some_and(|(last, most)| last <= most);
        self.mapping.is_video() && self.unfinished.is_none() && !page.is_continued && is_near
    }
}

/// How far the file is read.
#[derive(Debug, Clone)]
struct Place<'a> {
    position: usize,
    /// The page being read and its next segment.
    page: Option<(Page<'a>, usize)>,
    /// The streams of the current link of the chain.
    streams: Vec<Logical<'a>>,
    /// Where the current link starts.
    link: usize,
    /// The page being read has a wrong checksum.
    is_page_damaged: bool,
    /// The checksum of the page being read shows where it is wrong.
    correction: Option<Correction>,
    /// Pages behind this place that start a stream belong to the next link.
    first_pages_end: usize,
    /// Settings of the streams of a later link than the first, by track.
    configs: Vec<(u32, Arc<Vec<u8>>)>,
    /// Seconds where the current link starts and where it ends as far as it is read.
    start: f64,
    end: f64,
}

/// A packet with settings or comments of a stream.
#[cfg(feature = "rewrite")]
#[derive(Debug, Clone)]
struct LateHeader<'a> {
    serial: u32,
    packet: Unfinished<'a>,
}

#[derive(Debug, Clone)]
pub struct OggDemuxer<'a> {
    data: &'a [u8],
    limits: Limits,
    cancel: Cancel,
    info: MediaInfo,
    beginning: Place<'a>,
    place: Place<'a>,
    /// Errors that wait, as a packet can be told along with them.
    errors: VecDeque<Error>,
    has_checksums: bool,
    /// The one track read after a seek.
    only: Option<u32>,
    /// The last packet is not what was written, or something in front of it is missing.
    is_last_damaged: bool,
    /// Where the last packet of sound is over, when its page tells it, in ticks of the track.
    #[cfg(feature = "rewrite")]
    last_end: Option<i64>,
    /// Headers behind the first pages, for a new file.
    #[cfg(feature = "rewrite")]
    headers: Option<Vec<LateHeader<'a>>>,
}

impl<'a> OggDemuxer<'a> {
    pub fn new(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Result<Self> {
        Self::starting_at(data, 0, limits, cancel)
    }

    fn starting_at(data: &'a [u8], start: usize, limits: Limits, cancel: &Cancel) -> Result<Self> {
        let link = Link::read(data, start);
        if link.streams.is_empty() {
            return Err(Error::Malformed {
                what: "Ogg without the start of a stream",
                offset: start as u64,
            });
        }
        let mut info = MediaInfo::default();
        let mut streams = Vec::with_capacity(link.streams.len());
        for mut start in link.streams {
            let is_video = matches!(start.header.kind, TrackKind::Video(_));
            info.tracks.push(Track {
                id: start.serial,
                byte_count: None,
                nominal_frame_rate: is_video.then(|| start.header.time_base.seconds(1).recip()),
                kind: start.header.kind.clone(),
                time_base: start.header.time_base,
                duration: None,
                packet_count: None,
                codec_config: std::mem::take(&mut start.config),
            });
            let track = start.serial;
            streams.push(Logical::new(&start, track));
        }
        let beginning = Place {
            position: start,
            page: None,
            streams,
            link: start,
            is_page_damaged: false,
            correction: None,
            first_pages_end: link.end,
            configs: Vec::new(),
            start: 0.0,
            end: 0.0,
        };
        let mut demuxer = Self {
            data,
            limits,
            cancel: cancel.clone(),
            info,
            place: beginning.clone(),
            beginning,
            errors: VecDeque::new(),
            has_checksums: false,
            only: None,
            is_last_damaged: false,
            #[cfg(feature = "rewrite")]
            last_end: None,
            #[cfg(feature = "rewrite")]
            headers: None,
        };
        demuxer.find_durations();
        Ok(demuxer)
    }

    fn find_durations(&mut self) {
        let start = self.data.len().saturating_sub(TAIL_BYTES);
        let tail = self.data.get(start..).unwrap_or_default();
        let (mut is_last_foreign, mut has_late_start) = (false, false);
        for found in memmem::find_iter(tail, CAPTURE) {
            let Ok(page) = Page::parse(self.data, start + found) else {
                continue;
            };
            let streams = &self.beginning.streams;
            let place = streams.iter().position(|stream| stream.serial == page.serial);
            is_last_foreign = place.is_none();
            has_late_start |= page.is_first && page.start >= self.beginning.first_pages_end;
            let Some((stream, track)) = place.and_then(|at| streams.get(at).zip(self.info.tracks.get_mut(at))) else {
                continue;
            };
            if let Some(time) = page.granule.and_then(|granule| stream.mapping.time(granule)) {
                let seconds = track.time_base.seconds(stream.mapping.end(time));
                track.duration = Duration::try_from_secs_f64(seconds).ok();
            }
        }
        if is_last_foreign || has_late_start {
            while !self.cancel.is_cancelled() && self.enter_page() {
                self.errors.clear();
            }
            let duration = Duration::try_from_secs_f64(self.place.end).ok();
            for track in &mut self.info.tracks {
                track.duration = duration;
            }
            self.rewind();
        }
        self.info.duration = self.info.tracks.iter().filter_map(|track| track.duration).max();
    }

    fn drop_unfinished(&mut self) {
        for stream in &mut self.place.streams {
            if let Some(rest) = stream.unfinished.take() {
                self.errors.push_back(Error::Truncated {
                    what: "Ogg packet",
                    offset: rest.offset as u64,
                });
            }
        }
    }

    /// Goes on with the streams that start at this place, unless none of them is known, as with a damaged page.
    fn enter_link(&mut self, position: usize) {
        let link = Link::read(self.data, position);
        self.place.first_pages_end = link.end;
        if link.streams.iter().all(|start| start.header.mapping == Mapping::Other) {
            return;
        }
        self.drop_unfinished();
        self.place.link = position;
        self.place.start = self.place.end;
        self.place.configs.clear();
        let mut free: Vec<&Track> = self.info.tracks.iter().collect();
        let mut streams = Vec::with_capacity(link.streams.len());
        for mut start in link.streams {
            let is_same = |track: &&Track| match (&track.kind, &start.header.kind) {
                (TrackKind::Video(known), TrackKind::Video(new)) => known.codec == new.codec,
                (known, new) => std::mem::discriminant(known) == std::mem::discriminant(new),
            };
            let Some(place) = free.iter().position(is_same) else {
                if let Some(codec) = codec_of(&start.header.kind) {
                    let what = format!(
                        "a chained Ogg file that goes on with a stream of {codec}, which its start does not have"
                    );
                    self.errors.push_back(Error::Unsupported(what));
                }
                continue;
            };
            let track = free.remove(place).id;
            let config = Arc::new(std::mem::take(&mut start.config));
            let mut stream = Logical::new(&start, track);
            if !config.is_empty() {
                self.place.configs.push((track, Arc::clone(&config)));
                stream.new_config = Some(config);
            }
            streams.push(stream);
        }
        self.place.streams = streams;
    }

    fn next_capture(&self, from: usize) -> usize {
        let found = occurrences(self.data, from, CAPTURE, &self.cancel).next();
        found.unwrap_or(self.data.len())
    }

    fn enter_page(&mut self) -> bool {
        if self.place.position >= self.data.len() {
            self.drop_unfinished();
            return false;
        }
        let page = match Page::parse(self.data, self.place.position) {
            Ok(page) => page,
            Err(error) => {
                self.errors.push_back(error);
                self.place.position = self.next_capture(self.place.position + 1);
                return true;
            }
        };
        let offset = page.start as u64;
        let condition = if self.has_checksums {
            page.condition(self.data)
        } else {
            Condition::Whole
        };
        self.place.is_page_damaged = condition == Condition::Damaged;
        self.place.correction = match condition {
            Condition::OneWrongByte(correction) => Some(correction),
            Condition::Whole | Condition::Damaged => None,
        };
        let page = self
            .place
            .correction
            .map_or(page, |correction| page.corrected(self.data, correction));
        if condition != Condition::Whole {
            self.errors.push_back(Error::Malformed {
                what: "checksum of an Ogg page",
                offset,
            });
        }
        if page.is_first && page.start >= self.place.first_pages_end {
            self.enter_link(page.start);
        }
        let is_followed = |end: usize| {
            self.data
                .get(end..)
                .is_none_or(|rest| rest.is_empty() || rest.starts_with(CAPTURE))
        };
        // a wrong size must not hide the pages behind this one
        self.place.position = if self.place.is_page_damaged && !is_followed(page.end()) {
            self.next_capture(page.start + 1)
        } else {
            page.end()
        };
        let Some(stream) = self
            .place
            .streams
            .iter_mut()
            .find(|stream| stream.serial == page.serial)
        else {
            return true;
        };
        if let Some(time) = page.granule.and_then(|granule| stream.mapping.time(granule)) {
            let end = self.place.start + stream.time_base.seconds(stream.mapping.end(time));
            self.place.end = self.place.end.max(end);
        }
        let is_next = stream.next_page.is_none_or(|expected| expected == page.number);
        if !is_next && (self.place.is_page_damaged || !stream.goes_on_with(&page)) {
            self.errors.push_back(Error::Malformed {
                what: "Ogg: a page is missing",
                offset,
            });
            stream.unfinished = None;
            stream.is_behind_gap = true;
        }
        stream.next_page = Some(page.number.wrapping_add(1));
        // what is left of a packet whose start was not read is of no use
        let is_lost = page.is_continued && stream.unfinished.is_none();
        let first = if is_lost {
            page.part(0).map_or(0, |(_, next)| next)
        } else {
            0
        };
        if !page.is_continued {
            stream.unfinished = None;
        }
        self.place.page = Some((page, first));
        true
    }

    /// Time of a packet in ticks of its track, whose first stream may have had others.
    fn track_time(&self, stream: &Logical<'_>, time: i64) -> i64 {
        let track = self.info.tracks.iter().find(|track| track.id == stream.track);
        let Some(base) = track.map(|track| track.time_base) else {
            return time;
        };
        let ticks = |seconds: f64| (seconds / base.seconds(1)).round() as i64;
        let time = if base == stream.time_base {
            time
        } else {
            ticks(stream.time_base.seconds(time))
        };
        time.saturating_add(ticks(self.place.start))
    }

    /// Takes a part of a packet; a packet that is complete with it is returned.
    fn add(&mut self, page: &Page<'a>, part: Part<'a>) -> Result<Option<Packet<'a>>> {
        let Some(stream) = self
            .place
            .streams
            .iter_mut()
            .find(|stream| stream.serial == page.serial)
        else {
            return Ok(None);
        };
        if self.only.is_some_and(|only| only != stream.track) {
            return Ok(None);
        }
        let data = match self.place.correction {
            Some(correction) => correction.apply(part.data, part.offset),
            None => Cow::Borrowed(part.data),
        };
        let whole = match stream.unfinished.take() {
            Some(mut start) => {
                start.data.to_mut().extend_from_slice(&data);
                start.is_damaged |= self.place.is_page_damaged;
                start
            }
            None => Unfinished {
                data,
                offset: part.offset,
                is_damaged: self.place.is_page_damaged,
            },
        };
        if whole.data.len() as u64 > self.limits.max_packet_bytes {
            return Err(Error::LimitExceeded {
                what: "packet size in bytes",
                limit: self.limits.max_packet_bytes,
            });
        }
        if !part.is_last {
            stream.unfinished = Some(whole);
            return Ok(None);
        }
        stream.stated = page.granule.filter(|_| part.is_last_on_page);
        let stated = stream.stated.and_then(|granule| stream.mapping.time(granule));
        // the headers of all sound stand on pages at the position zero, whatever they look like
        let is_late_header = stream.mapping == Mapping::Sound && stream.time == Some(0) && stream.stated == Some(0);
        let payload = stream.mapping.payload(&whole.data).filter(|_| !is_late_header);
        let Some((header, key)) = payload else {
            // damage can make a picture look like a header
            stream.is_behind_gap |= whole.is_damaged;
            #[cfg(feature = "rewrite")]
            if let Some(headers) = &mut self.headers {
                headers.push(LateHeader {
                    serial: page.serial,
                    packet: whole,
                });
            }
            return Ok(None);
        };
        self.is_last_damaged = whole.is_damaged || stream.is_behind_gap && stream.mapping.is_video();
        stream.is_behind_gap = false;
        let pts = if stream.mapping == Mapping::Sound {
            // the position is that of the end
            std::mem::replace(&mut stream.time, stated)
        } else {
            let time = stated.or(stream.time);
            stream.time = time.map(|time| time + 1);
            time
        };
        let data = match whole.data {
            Cow::Borrowed(data) => Cow::Borrowed(data.get(header..).unwrap_or_default()),
            Cow::Owned(mut data) => {
                data.drain(..header.min(data.len()));
                Cow::Owned(data)
            }
        };
        let (track, new_config) = (stream.track, stream.new_config.take());
        #[cfg(feature = "rewrite")]
        let mapping = stream.mapping;
        let place = self.place.streams.iter().find(|stream| stream.serial == page.serial);
        #[cfg(feature = "rewrite")]
        {
            let end = stated.filter(|_| mapping == Mapping::Sound);
            self.last_end = end.zip(place).map(|(time, stream)| self.track_time(stream, time));
        }
        let pts = pts.zip(place).map(|(time, stream)| self.track_time(stream, time));
        Ok(Some(Packet {
            track,
            offset: (whole.offset + header) as u64,
            pts,
            dts: pts,
            key,
            new_config: new_config.map(Arc::unwrap_or_clone),
            data,
        }))
    }
}

impl<'a> Demuxer<'a> for OggDemuxer<'a> {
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
            if let Some(error) = self.errors.pop_front() {
                return Err(error);
            }
            let Some((page, segment)) = self.place.page.take() else {
                if !self.enter_page() && self.errors.is_empty() {
                    return Ok(None);
                }
                continue;
            };
            if let Some((part, next)) = page.part(segment) {
                self.place.page = Some((page, next));
                if let Some(packet) = self.add(&page, part)? {
                    return Ok(Some(packet));
                }
            }
        }
    }

    fn rewind(&mut self) {
        self.place = self.beginning.clone();
        self.errors.clear();
        self.only = None;
    }

    fn seek(&mut self, track: u32, pts: i64) -> Result<()> {
        self.rewind();
        self.only = Some(track);
        let mut target = None;
        loop {
            self.cancel.check()?;
            // a packet may begin on this page and end on a later one
            let place = self.place.clone();
            match self.next_packet() {
                Ok(Some(packet)) => {
                    let is_before = packet.pts.is_none_or(|found| found <= pts);
                    if !is_before {
                        break;
                    }
                    if packet.key || target.is_none() {
                        target = Some(place);
                    }
                }
                Ok(None) => break,
                Err(_) => {}
            }
        }
        if let Some(place) = target {
            self.place = place;
            for stream in &mut self.place.streams {
                let config = self.place.configs.iter().find(|(track, _)| *track == stream.track);
                stream.new_config = config.map(|(_, config)| Arc::clone(config));
            }
        } else {
            self.rewind();
            self.only = Some(track);
        }
        self.errors.clear();
        Ok(())
    }

    fn verify_checksums(&mut self, enabled: bool) {
        self.has_checksums = enabled;
    }
}
