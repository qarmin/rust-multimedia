//! Ogg (RFC 3533): pages with packets of one or more streams, one after another or mixed.

mod codec;
#[cfg(feature = "repair")]
pub(crate) mod headless;
mod link;
mod packets;
pub(crate) mod page;
mod seek;
#[cfg(any(feature = "repair", feature = "tags"))]
pub(crate) mod writer;

use alloc::{borrow::Cow, boxed::Box, collections::VecDeque, vec, vec::Vec};
use core::ops::Range;

pub(super) use self::seek::find_lost_start;
#[cfg(feature = "repair")]
pub(crate) use self::{
    codec::Timing,
    writer::{PageWriter, copy_headers, set_checksum},
};
use self::{
    link::{Link, Stream, page_behind},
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
    has_skeleton: bool,
    /// The first page of the sound itself.
    #[cfg(feature = "cut")]
    pub(crate) first_header: u64,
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
    /// The end was not known when the first link was opened, so more of them are added while they are read.
    is_endless: bool,
    states: Vec<State>,
    data: Vec<u8>,
    ready: VecDeque<Ready>,
    problems: Problems,
    /// Pages behind the last link, whose headers are broken.
    #[cfg(feature = "repair")]
    unread: Range<u64>,
    /// Whole frames of FLAC in damaged pages, with their places. `None` when nobody asks for them.
    #[cfg(feature = "repair")]
    rescued: Option<Vec<(u64, Vec<u8>)>>,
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
            #[cfg(feature = "repair")]
            rescued: None,
            input,
            tracks: describe(&links),
            is_endless: end == u64::MAX,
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

    /// Frames of FLAC that were whole in the damaged pages since the last call. From the first one on they are looked for.
    #[cfg(feature = "repair")]
    pub(crate) fn take_rescued(&mut self) -> Vec<(u64, Vec<u8>)> {
        self.rescued.replace(Vec::new()).unwrap_or_default()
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

    /// When the sound of the first stream of every link is played, in samples of that link.
    #[cfg(feature = "cut")]
    pub(crate) fn spans(&self) -> Vec<Range<i64>> {
        let span = |link: &Link| {
            let stream = link.streams.first();
            stream.map_or(0..0, |stream| stream.base..stream.base.saturating_add(stream.samples()))
        };
        self.links.iter().map(span).collect()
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
        #[cfg(feature = "cut")]
        let mut first_header = None;
        let mut next = page::find(&mut self.input, headers.clone())?;
        while let Some(page) = next {
            if page.serial == stream.serial {
                #[cfg(feature = "cut")]
                {
                    first_header.get_or_insert(page.offset);
                }
                pages = page.sequence.wrapping_add(1);
            }
            next = page_behind(&mut self.input, &page, headers.end)?;
        }
        Ok(Some(Outline {
            headers,
            has_skeleton: link.has_skeleton,
            #[cfg(feature = "cut")]
            first_header: first_header.unwrap_or(link.start),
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
        let before = core::mem::take(&mut self.states);
        let reached = before
            .iter()
            .map(|state| state.reached)
            .chain(core::iter::repeat(i64::MIN));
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
}

/// Reads the headers of all links and lines them up. Those of a stream whose end is not known are added while it is read.
fn read_links(input: &mut Input<'_>, start: u64, end: u64, problems: &mut Problems) -> Result<Vec<Link>> {
    if end == u64::MAX {
        return Ok(vec![Link::open_endless(input, start)?]);
    }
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

/// The tracks of the first link with the length of the whole chain, when that is known.
fn describe(links: &[Link]) -> Vec<Track> {
    let is_endless = links.last().is_some_and(|link| link.pages.end == u64::MAX);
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
            coded_bytes: (has_all && !is_endless).then_some(bytes),
            samples: u64::try_from(end).ok().filter(|_| !is_endless),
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
        core::mem::take(&mut self.problems)
    }
}
