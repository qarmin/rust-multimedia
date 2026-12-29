//! Writing the readable packets of an Ogg file into pages of their own.

use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap},
    ops::Range,
};

use super::{
    LateHeader, Logical, OggDemuxer,
    page::{Condition, FULL_SEGMENT, Label, Page},
    stream::Mapping,
};
use crate::{
    containers::{
        Demuxer,
        output::Output,
        rewrite::{Changes, Choice, Choose, Details, Kept, Rewrite, Sink},
    },
    error::{Error, Result},
    media::Packet,
};

/// First packet of a stream that describes the others.
const SKELETON: &[u8] = b"fishead\0";
const MOST_SEGMENTS: usize = 255;
const VP8_SHOW_FRAME: u8 = 1 << 4;

/// Data of a page.
enum Piece<'a> {
    /// A part of the old file.
    Old {
        data: &'a [u8],
        start: usize,
    },
    New(Vec<u8>),
}

impl<'a> Piece<'a> {
    fn new(data: &Cow<'a, [u8]>, start: usize, range: Range<usize>) -> Self {
        match data {
            Cow::Borrowed(data) => Self::Old {
                data: data.get(range.clone()).unwrap_or_default(),
                start: start + range.start,
            },
            Cow::Owned(data) => Self::New(data.get(range).unwrap_or_default().to_vec()),
        }
    }

    fn bytes(&self) -> &[u8] {
        match self {
            Self::Old { data, .. } => data,
            Self::New(data) => data,
        }
    }
}

/// The page of a stream that is being filled.
struct Pages<'a> {
    label: Label,
    segments: Vec<u8>,
    pieces: Vec<Piece<'a>>,
    has_end: bool,
    /// Packets behind the headers were read, whether they are written or not.
    has_content: bool,
    /// Position of the last page.
    granule: u64,
    /// Number of the last key picture.
    key: i64,
    /// How much earlier the last packet is than in the old file, in ticks of the track.
    earlier: i64,
    /// Where the part of the new file ends that the last packet belongs to, in ticks of the track.
    limit: Option<i64>,
}

impl<'a> Pages<'a> {
    const fn new(serial: u32, number: u32) -> Self {
        Self {
            label: Label {
                is_continued: false,
                is_first: false,
                is_last: false,
                granule: None,
                serial,
                number,
            },
            segments: Vec::new(),
            pieces: Vec::new(),
            has_end: false,
            has_content: false,
            granule: 0,
            key: 0,
            earlier: 0,
            limit: None,
        }
    }

    fn write(&mut self, output: &mut Output<'a>) {
        self.label.granule = (self.has_end || self.label.is_last).then_some(self.granule);
        let header = self.label.header(&self.segments, self.pieces.iter().map(Piece::bytes));
        output.push(&header);
        for piece in self.pieces.drain(..) {
            match piece {
                Piece::Old { data, start } => output.copy(start..start + data.len()),
                Piece::New(data) => output.push(&data),
            }
        }
        self.segments.clear();
        self.has_end = false;
        self.label.is_continued = false;
        self.label.number = self.label.number.wrapping_add(1);
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "parts of the file outlive a reference to the packet"
    )]
    fn add(&mut self, data: Cow<'a, [u8]>, start: usize, output: &mut Output<'a>) {
        let full = usize::from(FULL_SEGMENT);
        let mut done = 0;
        loop {
            if self.segments.len() == MOST_SEGMENTS {
                self.write(output);
                self.label.is_continued = done > 0;
            }
            let room = MOST_SEGMENTS - self.segments.len();
            let whole = ((data.len() - done) / full).min(room);
            self.segments.resize(self.segments.len() + whole, FULL_SEGMENT);
            let mut end = done + whole * full;
            let is_end = whole < room;
            if is_end {
                self.segments.push((data.len() - end) as u8);
                end = data.len();
            }
            self.pieces.push(Piece::new(&data, start, done..end));
            done = end;
            if is_end {
                self.has_end = true;
                return;
            }
        }
    }

    /// Ends the page at this position.
    fn end(&mut self, granule: u64, output: &mut Output<'a>) {
        self.granule = granule;
        if !self.segments.is_empty() {
            self.write(output);
        }
    }

    fn close(&mut self, output: &mut Output<'a>) {
        self.label.is_last = true;
        self.write(output);
    }
}

type Streams<'a> = HashMap<u32, Pages<'a>>;

/// Numbers of the streams in the new file: those of the old one, unless a file in front of it has them.
struct Serials<'u> {
    used: &'u mut BTreeSet<u32>,
    /// By the old ones.
    new: HashMap<u32, u32>,
    next: u32,
}

impl Serials<'_> {
    fn of(&mut self, serial: u32) -> u32 {
        if let Some(&new) = self.new.get(&serial) {
            return new;
        }
        let mut new = serial;
        while !self.used.insert(new) {
            new = self.next;
            self.next = self.next.wrapping_add(1);
        }
        self.new.insert(serial, new);
        new
    }
}

/// The new file: at most one link of the chain is open.
struct Chain<'a> {
    output: Output<'a>,
    streams: Streams<'a>,
    /// Seconds where the open link starts, and where the last one read so far ends.
    start: f64,
    end: f64,
}

impl<'a> OggDemuxer<'a> {
    /// Copies the pages that start the streams of the current link.
    fn begin_link(&self, output: &mut Output<'a>, changes: &Changes, serials: &mut Serials<'_>) -> Result<Streams<'a>> {
        let mut streams = Streams::new();
        let mut position = self.place.link;
        while position < self.place.first_pages_end {
            let page = Page::parse(self.data, position)?;
            if page.condition(self.data) != Condition::Whole {
                return Err(Error::Malformed {
                    what: "start of an Ogg stream",
                    offset: position as u64,
                });
            }
            let stream = self.place.streams.iter().find(|stream| stream.serial == page.serial);
            // an index of the old file, which nobody needs
            let is_skeleton = self
                .data
                .get(position..page.end())
                .is_some_and(|page| page.windows(SKELETON.len()).any(|name| name == SKELETON));
            if is_skeleton || stream.is_some_and(|stream| !changes.keeps(stream.track)) {
                position = page.end();
                continue;
            }
            let serial = serials.of(page.serial);
            if serial == page.serial {
                output.copy(position..page.end());
            } else {
                output.push(&page.header_with(serial));
                output.copy(page.body..page.end());
            }
            streams.insert(page.serial, Pages::new(serial, page.number.wrapping_add(1)));
            position = page.end();
        }
        Ok(streams)
    }

    fn add_headers(&mut self, streams: &mut Streams<'a>, output: &mut Output<'a>) -> Result<()> {
        for LateHeader { serial, packet } in self.headers.replace(Vec::new()).unwrap_or_default() {
            // the first pages are there already, and what stands before them belongs to another link
            if packet.offset < self.place.first_pages_end {
                continue;
            }
            let Some(pages) = streams.get_mut(&serial).filter(|pages| !pages.has_content) else {
                continue;
            };
            let is_theora = |mapping| matches!(mapping, Mapping::Theora { .. });
            let stream = self.place.streams.iter().find(|stream| stream.serial == serial);
            if packet.is_damaged && stream.is_some_and(|stream| is_theora(stream.mapping)) {
                return Err(Error::Malformed {
                    what: "headers of Theora",
                    offset: packet.offset as u64,
                });
            }
            pages.add(packet.data, packet.offset, output);
            pages.end(0, output);
        }
        Ok(())
    }

    /// Position in the open link of the new file for one in the current link of the old file.
    fn moved(&self, stream: &Logical<'_>, time: i64, pages: (i64, Option<i64>), start: f64) -> i64 {
        let (earlier, limit) = pages;
        let time = self.track_time(stream, time).saturating_sub(earlier);
        let time = limit.map_or(time, |limit| time.min(limit));
        let track = self.info.tracks.iter().find(|track| track.id == stream.track);
        let base = track.map_or(stream.time_base, |track| track.time_base);
        let unit = stream.time_base.seconds(1);
        if start == 0.0 && base == stream.time_base {
            time
        } else {
            ((base.seconds(time) - start) / unit).round() as i64
        }
    }

    fn add_packet(&self, packet: Packet<'a>, kept: Option<&Kept>, chain: &mut Chain<'a>) {
        let Some(stream) = self.place.streams.iter().find(|stream| stream.track == packet.track) else {
            return;
        };
        let Some(pages) = chain.streams.get_mut(&stream.serial) else {
            return;
        };
        pages.has_content = true;
        if let Some(kept) = kept {
            pages.earlier = kept.earlier;
            pages.limit = kept.within.map(|(_, end)| end);
        }
        let output = &mut chain.output;
        if stream.mapping.is_video() {
            if kept.is_none() {
                return;
            }
            let number = stream.time.map_or(0, |next| next - 1);
            let number = self.moved(stream, number, (pages.earlier, None), chain.start);
            if packet.key {
                pages.key = number;
            }
            let is_shown = packet.data.first().is_some_and(|first| first & VP8_SHOW_FRAME != 0);
            if stream.mapping == Mapping::DirectShow {
                let whole = [&[Mapping::direct_show_header(packet.key)], &*packet.data].concat();
                pages.add(Cow::Owned(whole), 0, output);
            } else {
                pages.add(packet.data, packet.offset as usize, output);
            }
            pages.end(stream.mapping.position(number, pages.key, is_shown), output);
            chain.end = chain.end.max(chain.start + stream.time_base.seconds(number + 1));
        } else {
            if kept.is_some() {
                pages.add(packet.data, packet.offset as usize, output);
            }
            if let Some(granule) = stream.stated.filter(|_| !pages.segments.is_empty()) {
                let granule = if stream.mapping == Mapping::Sound {
                    let time = i64::try_from(granule).unwrap_or(i64::MAX);
                    let time = self
                        .moved(stream, time, (pages.earlier, pages.limit), chain.start)
                        .max(0);
                    chain.end = chain.end.max(chain.start + stream.time_base.seconds(time));
                    time.cast_unsigned()
                } else {
                    granule
                };
                pages.end(granule, output);
            }
        }
    }

    /// Every picture gets a page of its own, as only the end of a page tells a time.
    fn write_links(
        &mut self,
        used: &mut BTreeSet<u32>,
        choose: &mut Choose<'_>,
        changes: &Changes,
        sink: &mut Sink<'_, 'a>,
    ) -> Result<()> {
        self.rewind();
        self.headers = Some(Vec::new());
        let mut serials = Serials {
            used,
            new: HashMap::new(),
            next: 0,
        };
        let mut chain = Chain {
            output: Output::new(self.data),
            streams: Streams::new(),
            start: 0.0,
            end: 0.0,
        };
        let mut link = None;
        loop {
            let packet = match self.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(_) => continue,
            };
            if link != Some(self.place.link) {
                close(&mut chain.streams, &mut chain.output);
            }
            let kept = match choose(&packet) {
                Choice::Leave => None,
                Choice::Keep(kept) => Some(kept),
                #[cfg(feature = "edit")]
                Choice::Stop => break,
            };
            if chain.streams.is_empty() {
                if kept.is_none() {
                    continue;
                }
                link = Some(self.place.link);
                chain.start = chain.end;
                chain.streams = self.begin_link(&mut chain.output, changes, &mut serials)?;
            }
            self.add_headers(&mut chain.streams, &mut chain.output)?;
            self.add_packet(packet, kept.as_ref(), &mut chain);
        }
        close(&mut chain.streams, &mut chain.output);
        self.headers = None;
        sink(chain.output)
    }
}

impl<'a> Rewrite<'a> for OggDemuxer<'a> {
    fn rewrite(&mut self, choose: &mut Choose<'_>, changes: &Changes, sink: &mut Sink<'_, 'a>) -> Result<()> {
        self.write_links(&mut BTreeSet::new(), choose, changes, sink)
    }

    #[cfg(feature = "edit")]
    fn rewrite_behind(
        &mut self,
        used: &mut BTreeSet<u32>,
        choose: &mut Choose<'_>,
        changes: &Changes,
        sink: &mut Sink<'_, 'a>,
    ) -> Result<()> {
        self.write_links(used, choose, changes, sink)
    }

    #[cfg(feature = "convert")]
    fn sound_settings(&self, track: u32) -> Option<crate::containers::convert::SoundSettings> {
        super::account::settings_of_sound(self, track)
    }

    #[cfg(feature = "convert")]
    fn label(&self, track: u32) -> crate::containers::convert::Label {
        super::account::label_of(self, track)
    }

    #[cfg(feature = "convert")]
    fn story(&self) -> crate::containers::convert::Story {
        super::account::story(self)
    }

    #[cfg(feature = "repair")]
    fn is_last_damaged(&self) -> bool {
        self.is_last_damaged
    }

    fn last_details(&self) -> Details {
        Details {
            end: self.last_end,
            extras: Vec::new(),
        }
    }
}

fn close<'a>(streams: &mut Streams<'a>, output: &mut Output<'a>) {
    let mut pages: Vec<_> = streams.drain().map(|(_, pages)| pages).collect();
    pages.sort_unstable_by_key(|pages| pages.label.serial);
    for mut pages in pages {
        pages.close(output);
    }
}
