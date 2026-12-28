//! Ogg (RFC 3533): pages with packets of one or more streams, one after another or mixed.

mod codec;
#[cfg(feature = "repair")]
pub(crate) mod headless;
mod link;
pub(crate) mod page;
mod seek;
pub(crate) mod speex;
#[cfg(any(feature = "repair", feature = "tags"))]
pub(crate) mod writer;

use std::{borrow::Cow, collections::VecDeque, ops::Range};

pub(super) use self::seek::find_lost_start;
#[cfg(feature = "repair")]
pub(crate) use self::{
    codec::Timing,
    writer::{PageWriter, copy_headers, set_checksum},
};
use self::{
    link::{Link, Stream, page_behind},
    page::Page,
    seek::find_page,
};
use super::{ContainerFormat, Demuxer, foreign_tags};
use crate::{
    error::{Error, Result},
    input::Input,
    media::{Packet, TimeBase, Track, Trim},
    problem::{Problem, Problems},
};

/// Reading of one stream.
#[derive(Debug, Default)]
struct State {
    /// Number of the next page, unknown at the start and after damage.
    sequence: Option<u32>,
    recent: page::Recent,
    /// The start of a packet that goes on in the next page.
    partial: Option<(u64, Vec<u8>)>,
    /// Position of the next packet.
    position: i64,
    /// Whether the next packet really follows, so that `position` is exact.
    is_sure: bool,
    /// Time of the last packet. A link may be longer than its last page says, but times never go back.
    reached: i64,
    /// Handed out with the next packet.
    new_track: Option<Box<Track>>,
}

/// A link with a single stream.
#[cfg(feature = "repair")]
pub(crate) struct Outline {
    /// Pages in front of the sound.
    pub(crate) headers: Range<u64>,
    pub(crate) end: u64,
    /// Number of the first page with sound.
    pub(crate) first_page: u32,
    pub(crate) serial: u32,
    pub(crate) timing: Timing,
    pub(crate) track: Track,
    /// Position of the first packet.
    pub(crate) first: i64,
    /// To be taken away from the time of a packet for its position.
    pub(crate) base: i64,
}

/// A packet that waits to be handed out, in `OggDemuxer::data`.
#[derive(Debug)]
struct Ready {
    track: u32,
    offset: u64,
    data: Range<usize>,
    time: i64,
    duration: Option<u32>,
    trim: Trim,
}

#[derive(Debug)]
pub(crate) struct OggDemuxer<'a> {
    input: Input<'a>,
    tracks: Vec<Track>,
    links: Vec<Link>,
    /// The current link and the next page.
    link: usize,
    offset: u64,
    states: Vec<State>,
    data: Vec<u8>,
    ready: VecDeque<Ready>,
    problems: Problems,
    /// Pages behind the last link, whose headers are broken.
    #[cfg(feature = "repair")]
    unread: Range<u64>,
}

impl<'a> OggDemuxer<'a> {
    pub(crate) fn open(mut input: Input<'a>, start: u64) -> Result<Self> {
        let end = foreign_tags::trailing_start(&mut input)?.max(start);
        let mut problems = Problems::default();
        let links = read_links(&mut input, start, end, &mut problems)?;
        #[cfg(feature = "repair")]
        let unread = links
            .last()
            .filter(|_| !problems.is_empty())
            .map_or(end..end, |last| last.pages.end..end);
        let mut demuxer = Self {
            #[cfg(feature = "repair")]
            unread,
            input,
            tracks: describe(&links),
            links,
            link: 0,
            offset: 0,
            states: Vec::new(),
            data: Vec::new(),
            ready: VecDeque::new(),
            problems,
        };
        demuxer.enter_link(0, false);
        Ok(demuxer)
    }

    #[cfg(feature = "repair")]
    pub(crate) const fn input(&mut self) -> &mut Input<'a> {
        &mut self.input
    }

    #[cfg(feature = "repair")]
    pub(crate) fn unread(&self) -> Range<u64> {
        self.unread.clone()
    }

    /// The next packet of a link, `None` when none is left in it.
    #[cfg(feature = "repair")]
    pub(crate) fn next_packet_of(&mut self, link: usize) -> Result<Option<Packet<'_>>> {
        if self.ready.is_empty() && !self.fill()? || self.link != link {
            return Ok(None);
        }
        self.next_packet()
    }

    /// Whether the last packet was the last one that ends in its page.
    #[cfg(feature = "repair")]
    pub(crate) fn is_page_done(&self) -> bool {
        self.ready.is_empty()
    }

    /// What a new file needs to know about the link where the next packet is.
    #[cfg(feature = "cut")]
    pub(crate) fn current_outline(&mut self) -> Result<Outline> {
        let outline = self.outline(self.link)?;
        outline.ok_or_else(|| Error::damaged("the file has no stream", 0))
    }

    /// What a new file needs to know about a link, `None` behind the last one.
    #[cfg(feature = "repair")]
    pub(crate) fn outline(&mut self, link: usize) -> Result<Option<Outline>> {
        let Some(link) = self.links.get(link) else {
            return Ok(None);
        };
        let [stream] = &link.streams[..] else {
            return Err(Error::unsupported("repairing Ogg with several streams"));
        };
        if !link.has_only_sound() {
            return Err(Error::unsupported("repairing Ogg with other streams than sound"));
        }
        let headers = link.start..link.pages.start;
        // The first page of the link may have been read already.
        let mut timing = stream.timing.clone();
        timing.reset();
        let mut pages = 0;
        let mut next = page::find(&mut self.input, headers.clone())?;
        while let Some(page) = next {
            pages = page.sequence.wrapping_add(1);
            next = page_behind(&mut self.input, &page, headers.end)?;
        }
        Ok(Some(Outline {
            headers,
            end: link.pages.end,
            first_page: pages,
            serial: stream.serial,
            timing,
            track: stream.track.clone(),
            first: stream.first,
            base: stream.base.saturating_sub(stream.origin),
        }))
    }

    /// Goes to the first packet of a link. `is_change` says that packets of another one came before.
    fn enter_link(&mut self, index: usize, is_change: bool) {
        let Some(link) = self.links.get_mut(index) else {
            return;
        };
        self.link = index;
        self.offset = link.pages.start;
        let before = std::mem::take(&mut self.states);
        let reached = before
            .iter()
            .map(|state| state.reached)
            .chain(std::iter::repeat(i64::MIN));
        for ((stream, track), reached) in link.streams.iter_mut().zip(&self.tracks).zip(reached) {
            stream.timing.reset();
            self.states.push(State {
                reached,
                position: stream.first,
                is_sure: true,
                new_track: is_change.then(|| {
                    Box::new(Track {
                        id: track.id,
                        samples: None,
                        ..stream.track.clone()
                    })
                }),
                ..State::default()
            });
        }
    }

    /// Reads pages until a packet is ready; false at the end.
    fn fill(&mut self) -> Result<bool> {
        self.data.clear();
        while self.ready.is_empty() {
            let Some(link) = self.links.get(self.link) else {
                return Ok(false);
            };
            let end = link.pages.end;
            if self.offset >= end {
                let has_partial = self.states.iter_mut().any(|state| state.partial.take().is_some());
                let has_next = self.link + 1 < self.links.len();
                if has_next {
                    self.enter_link(self.link + 1, true);
                }
                if has_partial {
                    return Err(Error::truncated("the last packet of a stream has no end", end));
                }
                if !has_next {
                    return Ok(false);
                }
                continue;
            }
            match page::read(&mut self.input, self.offset)? {
                Some(page) => self.take_page(&page)?,
                None => self.skip_damage(end)?,
            }
        }
        Ok(true)
    }

    /// Goes to the next page behind bytes that are none.
    fn skip_damage(&mut self, end: u64) -> Result<()> {
        let start = self.offset;
        let next = page::find(&mut self.input, start + 1..end)?;
        self.offset = next.map_or(end, |page| page.offset);
        if next.is_none() && self.input.is_zeros(start..end)? {
            return Ok(());
        }
        let is_cut = next.is_none() && self.input.up_to(start, page::MARKER.len())? == page::MARKER;
        if let Some(link) = self.links.get_mut(self.link) {
            for (stream, state) in link.streams.iter_mut().zip(&mut self.states) {
                state.lose(stream);
                state.sequence = None;
            }
        }
        Err(if is_cut {
            Error::truncated("the last page is not complete", start)
        } else {
            Error::damaged(format!("{} bytes are no page", self.offset - start), start)
        })
    }

    /// Cuts a page into packets. When pages are missing in front of it, it is left for the next call.
    fn take_page(&mut self, page: &Page) -> Result<()> {
        let streams = self.links.get_mut(self.link).map(|link| &mut link.streams[..]);
        let mut streams = streams.unwrap_or_default().iter_mut().zip(&mut self.states).zip(0..);
        let Some(((stream, state), track)) = streams.find(|((stream, _), _)| stream.serial == page.serial) else {
            self.offset = page.end();
            return Ok(());
        };
        if state.recent.contains(page) {
            self.offset = page.end();
            return Err(Error::damaged("a page is there twice", page.offset));
        }
        let expected = state.sequence.replace(page.sequence.wrapping_add(1));
        let is_jump = expected.is_some_and(|expected| expected != page.sequence);
        let has_partial = state.partial.is_some();
        // Numbers may be wrong as long as the packets fit together.
        let is_torn = expected.is_some() && has_partial != page.is_continued();
        if is_torn || is_jump && !state.is_followed_by(stream, page, &mut self.input)? {
            state.lose(stream);
            state.sequence = Some(page.sequence);
            let error = if is_jump {
                Error::damaged("pages are missing", page.offset)
            } else {
                Error::damaged("a packet has no end", page.offset)
            };
            return Err(error);
        }
        self.offset = page.end();
        state.recent.add(page);

        let first = self.ready.len();
        let mut samples = 0;
        let limit = self.input.control().limits.max_packet_bytes;
        for (index, piece) in page.pieces().enumerate() {
            let bytes = self.input.exactly(piece.offset, piece.len, "a packet")?;
            let start = self.data.len();
            let mut offset = piece.offset;
            if index == 0 && page.is_continued() {
                // Without its start the packet is of no use.
                let Some((first_offset, mut partial)) = state.partial.take() else {
                    continue;
                };
                if partial.len() + piece.len > limit {
                    return Err(Error::limit("the size of a packet", limit as u64).at_offset(first_offset));
                }
                if !piece.is_end {
                    partial.extend_from_slice(bytes);
                    state.partial = Some((first_offset, partial));
                    continue;
                }
                offset = first_offset;
                self.data.extend(partial);
            } else if !piece.is_end {
                state.partial = Some((offset, bytes.to_vec()));
                continue;
            }
            self.data.extend_from_slice(bytes);
            if self.data.len() == start {
                continue;
            }
            let duration = stream.timing.duration(self.data.get(start..).unwrap_or_default());
            samples += i64::from(duration.unwrap_or(0));
            self.ready.push_back(Ready {
                track,
                offset,
                data: start..self.data.len(),
                time: 0,
                duration,
                trim: Trim::default(),
            });
        }
        state.set_times(stream, page, samples, self.ready.iter_mut().skip(first));
        Ok(())
    }
}

impl State {
    /// The next packet does not follow the last one.
    fn lose(&mut self, stream: &mut Stream) {
        self.partial = None;
        self.is_sure = false;
        stream.timing.reset();
    }

    /// Whether a page goes on exactly where the last one ended, whatever its number says.
    fn is_followed_by(&self, stream: &Stream, page: &Page, input: &mut Input<'_>) -> Result<bool> {
        let Some(position) = page.position else {
            return Ok(true);
        };
        let mut timing = stream.timing.clone();
        let mut samples = 0;
        let mut partial = self.partial.as_ref().map(|(_, data)| data.clone()).unwrap_or_default();
        for piece in page.pieces().filter(|piece| piece.is_end) {
            partial.extend_from_slice(input.exactly(piece.offset, piece.len, "a packet")?);
            samples += i64::from(timing.duration(&partial).unwrap_or(0));
            partial.clear();
        }
        let end = self.position.saturating_add(samples);
        Ok(self.is_sure && (end == position || page.is_last() && end > position))
    }

    /// The position of a page is the end of its last packet.
    fn set_times<'r>(
        &mut self,
        stream: &Stream,
        page: &Page,
        samples: i64,
        packets: impl DoubleEndedIterator<Item = &'r mut Ready>,
    ) {
        let mut packets: Vec<_> = packets.collect();
        if packets.is_empty() {
            return;
        }
        let expected = self.position.saturating_add(samples);
        let end = page.position.unwrap_or(expected);
        let start = if self.is_sure && end <= expected {
            self.position
        } else {
            let start = end.saturating_sub(samples).max(self.position);
            let first = packets.first().and_then(|packet| packet.duration).unwrap_or(0);
            let is_cut = page.is_last() && stream.timing.has_steady_packets();
            // The last packet may be longer than what is to be played, the lost ones were whole.
            let lost = start - self.position;
            let whole = u64::try_from(lost)
                .unwrap_or(0)
                .next_multiple_of(u64::from(first).max(1));
            let whole = self.position.saturating_add_unsigned(whole);
            if is_cut && whole < end { whole } else { start }
        };
        let mut unwanted = if page.is_last() {
            start.saturating_add(samples).saturating_sub(end).max(0)
        } else {
            0
        };
        self.is_sure = true;
        let (mut time, mut last) = (start, start);
        for packet in &mut packets {
            last = time;
            let played = time.saturating_sub(stream.origin).saturating_add(stream.base);
            packet.time = played.max(self.reached);
            self.reached = packet.time;
            if stream.base > 0 {
                // It would sound over the end of the link before.
                let early = u32::try_from(stream.origin.saturating_sub(time).max(0)).unwrap_or(u32::MAX);
                packet.trim.start = early.min(packet.duration.unwrap_or(0));
            }
            time = time.saturating_add(i64::from(packet.duration.unwrap_or(0)));
        }
        // A wrong position does not lead back.
        self.position = if page.is_last() || end <= start {
            time
        } else {
            end.max(last)
        };
        for packet in packets.iter_mut().rev() {
            let duration = packet.duration.unwrap_or(0);
            packet.trim.end = u32::try_from(unwanted).unwrap_or(u32::MAX).min(duration);
            unwanted -= i64::from(packet.trim.end);
        }
    }
}

/// Reads the headers of all links and lines them up.
fn read_links(input: &mut Input<'_>, start: u64, end: u64, problems: &mut Problems) -> Result<Vec<Link>> {
    let mut links = vec![Link::open(input, start, end)?];
    let Some(first) = links.first_mut() else {
        return Ok(links);
    };
    if first.measure(input)? {
        return Ok(links);
    }
    let mut has_next = first.measure_to_next(input)?;
    while has_next {
        let Some(last) = links.last() else {
            break;
        };
        let start = last.pages.end;
        let bases: Vec<_> = last
            .streams
            .iter()
            .map(|stream| (stream.base.saturating_add(stream.samples()), stream.track.time_base))
            .collect();
        let link = Link::open(input, start, end).and_then(|mut link| {
            let window = link.pages.clone();
            for stream in &mut link.streams {
                stream.find_first(input, window.clone())?;
            }
            has_next = link.measure_to_next(input)?;
            Ok(link)
        });
        match link {
            Ok(mut link) => {
                for (stream, (base, unit)) in link.streams.iter_mut().zip(bases) {
                    stream.base = rescaled(base, unit, stream.track.sample_rate);
                }
                links.push(link);
            }
            Err(error) if error.is_damage() => {
                problems.push(Problem::of_container(&error));
                break;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(links)
}

fn rescaled(ticks: i64, unit: TimeBase, sample_rate: u32) -> i64 {
    unit.to_samples(ticks, sample_rate)
}

/// The tracks of the first link with the length of the whole chain.
fn describe(links: &[Link]) -> Vec<Track> {
    let streams = links.first().map(|link| &link.streams[..]).unwrap_or_default();
    let tracks = streams.iter().enumerate().map(|(index, stream)| {
        let mut ends = links.iter().filter_map(|link| link.streams.get(index));
        let end = ends.next_back().map_or(0, |last| {
            let end = last.base.saturating_add(last.samples());
            rescaled(end, last.track.time_base, stream.track.sample_rate)
        });
        // With several streams nobody knows without reading everything.
        let has_all = streams.len() == 1;
        let bytes = links.iter().map(|link| link.pages.end - link.pages.start).sum();
        Track {
            id: index as u32,
            coded_bytes: has_all.then_some(bytes),
            samples: u64::try_from(end).ok(),
            ..stream.track.clone()
        }
    });
    tracks.collect()
}

impl Demuxer for OggDemuxer<'_> {
    fn format(&self) -> ContainerFormat {
        ContainerFormat::Ogg
    }

    fn source_size(&self) -> u64 {
        self.input.size()
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        if self.ready.is_empty() && !self.fill()? {
            return Ok(None);
        }
        let Some(ready) = self.ready.pop_front() else {
            return Ok(None);
        };
        let state = self.states.get_mut(ready.track as usize);
        Ok(Some(Packet {
            track: ready.track,
            offset: ready.offset,
            time: Some(ready.time),
            duration: ready.duration.map(u64::from),
            trim: ready.trim,
            new_track: state.and_then(|state| state.new_track.take()),
            data: Cow::Borrowed(self.data.get(ready.data).unwrap_or_default()),
        }))
    }

    fn seek(&mut self, track: u32, time: i64) -> Result<()> {
        let index = track as usize;
        self.ready.clear();
        let unit = self
            .tracks
            .get(index)
            .map_or(TimeBase::new(1, 1), |track| track.time_base);
        let local = |stream: &Stream| rescaled(time, unit, stream.track.sample_rate);
        let link = self.links.iter().rposition(|link| {
            let stream = link.streams.get(index);
            stream.is_some_and(|stream| stream.base <= local(stream))
        });
        let link = link.unwrap_or(0);
        self.states.clear();
        self.enter_link(link, self.links.len() > 1);
        let Some(link) = self.links.get(link) else {
            return Ok(());
        };
        let Some(stream) = link.streams.get(index) else {
            return Ok(());
        };
        let target = (local(stream) - stream.base).saturating_add(stream.origin);
        if let Some(page) = find_page(&mut self.input, link.pages.clone(), stream, target)? {
            self.offset = page.offset;
            for state in &mut self.states {
                state.is_sure = false;
            }
        }
        Ok(())
    }

    fn take_problems(&mut self) -> Problems {
        std::mem::take(&mut self.problems)
    }
}
