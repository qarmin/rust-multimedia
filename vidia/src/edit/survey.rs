//! Reads all packets of a file once and remembers what has to be known to cut it.

use std::{collections::BTreeSet, ops::Range, sync::Arc};

use super::{
    pictures::{Collector, Pictures},
    times::interpolate,
};
#[cfg(feature = "convert")]
use crate::{codecs::sound::vorbis, containers::convert::SoundSettings, format::ContainerFormat};
use crate::{
    containers::rewrite::{Abilities, Begin, BoxedRewrite},
    control::{Control, Meter, Stage, Unit},
    error::{Error, Result},
    media::{Packet, TimeBase, Track, TrackKind},
};

/// Reading goes on until all tracks are this many seconds behind the last wanted time, as they do not lie side by side.
const MARGIN: f64 = 10.0;
/// Reading begins at a key picture so many seconds before the first wanted time, or further back where key pictures are
/// rare. Even the smallest is long, as text may be shown for some time.
const LEADS: [f64; 3] = [30.0, 120.0, 480.0];
/// Part of the time before the first wanted one that has to be saved.
const LEAST_SAVED: f64 = 0.5;
/// Sound has to be known so many seconds before the part that it belongs to.
const LEAD_OF_SOUND: f64 = 0.5;
/// Packets at the front in which all videos tell their settings.
const FRONT_PACKETS: usize = 64;

/// Times of the packets of a track that is not video.
#[derive(Debug, Default)]
pub(crate) struct Times {
    starts: Vec<Option<i64>>,
    ends: Vec<Option<i64>>,
    /// Packets whose time the file tells.
    pub(crate) told: BTreeSet<usize>,
    /// Where the next packet begins when it does not tell it, as far as the length of the last one is known.
    expected: Option<i64>,
}

pub(crate) enum Content {
    Video(Arc<Pictures>),
    Other(Times),
}

/// What is known about a track.
pub(crate) struct Known {
    pub(crate) track: Track,
    pub(crate) abilities: Abilities,
    /// The file hides packets in the middle, which have the time of the first one behind them.
    pub(crate) leaves_out: bool,
    pub(crate) content: Content,
    /// Of every packet.
    pub(crate) sizes: Vec<u32>,
}

pub(crate) struct Survey {
    pub(crate) tracks: Vec<Known>,
    pub(crate) dropped: Vec<u32>,
    /// Where the packets are counted from.
    pub(crate) begin: Option<Begin>,
    /// Seconds from which on the file does not show the packets of the track that decides, although it has them.
    hidden_from: Option<f64>,
}

enum Collected {
    Video(Box<Collector>),
    Other(Times),
}

struct Source {
    track: Track,
    collected: Collected,
    sizes: Vec<u32>,
    is_behind: bool,
    /// Tells where the packets of Vorbis begin between those with a time.
    #[cfg(feature = "convert")]
    vorbis: Option<vorbis::Count>,
}

impl Source {
    #[cfg_attr(
        not(feature = "convert"),
        expect(unused_variables, reason = "only conversion counts samples")
    )]
    fn new(track: &Track, demuxer: &BoxedRewrite<'_>) -> Self {
        Self {
            track: track.clone(),
            collected: match track.kind {
                TrackKind::Video(_) => Collected::Video(Box::new(Collector::new(track))),
                _ => Collected::Other(Times::default()),
            },
            sizes: Vec::new(),
            is_behind: false,
            #[cfg(feature = "convert")]
            vorbis: match demuxer.sound_settings(track.id) {
                Some(SoundSettings::Vorbis(_, blocks)) => Some(vorbis::Count::new(blocks)),
                _ => None,
            },
        }
    }

    fn add(&mut self, packet: &Packet<'_>, end: Option<i64>, last_wanted: f64) {
        match &mut self.collected {
            Collected::Video(collector) => collector.add(packet),
            Collected::Other(times) => {
                times.add(packet.pts, end);
                #[cfg(feature = "convert")]
                if let Some(count) = &mut self.vorbis {
                    times.expect_next(count.of(&packet.data, times.count() == 1));
                }
            }
        }
        self.sizes.push(packet.data.len() as u32);
        let time = packet.dts.or(packet.pts);
        self.is_behind = time.is_some_and(|time| self.track.time_base.seconds(time) > last_wanted + MARGIN);
    }

    fn finish(self, demuxer: &BoxedRewrite<'_>) -> Result<Known> {
        let abilities = demuxer.abilities(self.track.id);
        let content = match self.collected {
            Collected::Video(collector) => {
                let pictures = collector.finish(abilities);
                Content::Video(Arc::new(
                    pictures.ok_or_else(|| Error::Unsupported("cutting a file without times".to_owned()))?,
                ))
            }
            Collected::Other(mut times) => {
                times.finish(self.track.time_base);
                Content::Other(times)
            }
        };
        Ok(Known {
            leaves_out: demuxer.leaves_out(self.track.id),
            track: self.track,
            abilities,
            content,
            sizes: self.sizes,
        })
    }
}

fn new_sources(demuxer: &BoxedRewrite<'_>, dropped: &[u32]) -> Vec<Source> {
    let tracks = demuxer.info().tracks.iter();
    tracks
        .filter(|track| !dropped.contains(&track.id))
        .map(|track| Source::new(track, demuxer))
        .collect()
}

fn begin_for(demuxer: &BoxedRewrite<'_>, seconds: f64, dropped: &[u32]) -> Option<Begin> {
    let mut tracks = demuxer.info().tracks.iter();
    let track = tracks.find(|track| track.video().is_some() && !dropped.contains(&track.id))?;
    Some(Begin {
        track: track.id,
        pts: (seconds / track.time_base.seconds(1)) as i64,
    })
}

/// Some files have the settings of the video only in its first packet.
fn learn_front(demuxer: &mut BoxedRewrite<'_>, sources: &mut [Source]) {
    demuxer.rewind();
    let packets = std::iter::from_fn(|| demuxer.next_packet().transpose()).take(FRONT_PACKETS);
    let mut seen = BTreeSet::new();
    for packet in packets.flatten() {
        let source = sources.iter_mut().find(|source| source.track.id == packet.track);
        if let Some(Source {
            collected: Collected::Video(collector),
            ..
        }) = source
            && seen.insert(packet.track)
        {
            collector.learn(&packet);
        }
    }
}

#[cfg(feature = "convert")]
impl Survey {
    /// What a new file of another container can do counts, not what the old one could.
    pub(crate) fn fit_into(&mut self, container: ContainerFormat) {
        let can_hide = container == ContainerFormat::Mp4;
        for known in &mut self.tracks {
            // both containers can say that sound begins before the video
            let is_sound = matches!(known.track.kind, TrackKind::Audio { .. });
            known.abilities = Abilities {
                first_time: if can_hide || is_sound { i64::MIN } else { 0 },
                needs_times: false,
                takes_guesses: true,
                ..known.abilities
            };
            if let Content::Video(pictures) = &mut known.content {
                Arc::make_mut(pictures).fit_into(can_hide);
            }
        }
    }
}

impl Survey {
    /// Reads the whole file.
    pub(crate) fn new(
        demuxer: &mut BoxedRewrite<'_>,
        length: usize,
        dropped: &[u32],
        control: &Control,
    ) -> Result<Self> {
        let everything = 0.0..f64::MAX;
        Self::of_parts(demuxer, length, &[everything], dropped, control)
    }

    /// Reads as much of the file as is needed for parts in rising order.
    pub(crate) fn of_parts(
        demuxer: &mut BoxedRewrite<'_>,
        length: usize,
        parts: &[Range<f64>],
        dropped: &[u32],
        control: &Control,
    ) -> Result<Self> {
        let first_wanted = parts.first().map_or(0.0, |part| part.start);
        let last_wanted = parts.last().map_or(0.0, |part| part.end);
        let meter = control.stage(Stage::Reading, Unit::Bytes, length as u64, 1.0);
        for lead in LEADS {
            if lead > first_wanted * LEAST_SAVED {
                break;
            }
            let from = first_wanted - lead;
            let Some(begin) = begin_for(demuxer, from, dropped) else {
                break;
            };
            let mut sources = new_sources(demuxer, dropped);
            learn_front(demuxer, &mut sources);
            if demuxer.begin_at(begin)? {
                let survey = Self::read(demuxer, sources, last_wanted, dropped, &meter)?;
                if survey.has_all_for(first_wanted, from) {
                    return Ok(Self {
                        begin: Some(begin),
                        ..survey
                    });
                }
            }
        }
        demuxer.rewind();
        let sources = new_sources(demuxer, dropped);
        Self::read(demuxer, sources, last_wanted, dropped, &meter)
    }

    /// Goes on reading until all tracks are over what is wanted.
    fn read(
        demuxer: &mut BoxedRewrite<'_>,
        mut sources: Vec<Source>,
        last_wanted: f64,
        dropped: &[u32],
        meter: &Meter,
    ) -> Result<Self> {
        loop {
            meter.check()?;
            let packet = match demuxer.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(error @ Error::Unsupported(_)) => return Err(error),
                Err(_) => continue,
            };
            meter.reach(packet.offset);
            if let Some(source) = sources.iter_mut().find(|source| source.track.id == packet.track) {
                source.add(&packet, demuxer.last_details().end, last_wanted);
            }
            // text comes too rarely to wait for it
            let mut steady = sources
                .iter()
                .filter(|source| !matches!(source.track.kind, TrackKind::Other))
                .peekable();
            if steady.peek().is_some() && steady.all(|source| source.is_behind) {
                break;
            }
        }
        let mut ends = Vec::new();
        for source in &sources {
            let end = demuxer.shown_until(source.track.id)?;
            ends.push((source.track.id, end.map(|end| source.track.time_base.seconds(end))));
        }
        let tracks = sources.into_iter().map(|source| source.finish(demuxer));
        let survey = Self {
            tracks: tracks.collect::<Result<_>>()?,
            dropped: dropped.to_vec(),
            begin: None,
            hidden_from: None,
        };
        Ok(Self {
            hidden_from: survey.hidden_from(&ends),
            ..survey
        })
    }

    /// Pictures that are hidden in the middle can only be left out when the video is encoded again, as others may need
    /// them, and packets of sound only when they are small.
    pub(crate) fn refuse_cuts(&self, encoded: Option<u32>) -> Result<()> {
        let is_possible = |known: &Known| {
            let is_small = matches!(known.content, Content::Other(_)) && !known.abilities.cuts_sound;
            encoded.is_some_and(|encoded| known.track.id == encoded || is_small)
        };
        if self.tracks.iter().all(|known| !known.leaves_out || is_possible(known)) {
            Ok(())
        } else {
            Err(Error::Unsupported(
                "copying a track that is shown without a part in its middle".to_owned(),
            ))
        }
    }

    fn hidden_from(&self, ends: &[(u32, Option<f64>)]) -> Option<f64> {
        /// An end may be rounded and miss one of the times by so much.
        const ROUNDING: f64 = 0.002;
        let (known, pictures) = self.main()?;
        let (_, end) = ends.iter().find(|(track, _)| *track == known.track.id)?;
        let last = pictures.list.iter().map(|picture| picture.pts).max()?;
        end.filter(|end| known.track.time_base.seconds(last) + ROUNDING > *end)
    }

    /// Wanted parts without what the old file does not show either.
    pub(crate) fn visible(&self, mut parts: Vec<Range<f64>>) -> Vec<Range<f64>> {
        if let Some(end) = self.hidden_from {
            for part in &mut parts {
                part.end = part.end.min(end);
            }
            parts.retain(|part| part.start < part.end);
        }
        parts
    }

    /// The file shows its last picture.
    pub(crate) const fn shows_end(&self) -> bool {
        self.hidden_from.is_none()
    }

    /// Whether what was read has all that a part starting then may need, when reading began around `from`.
    fn has_all_for(&self, seconds: f64, from: f64) -> bool {
        let start = self.main().and_then(|(_, pictures)| pictures.last_start(seconds));
        let Some(start) = start.filter(|&start| start > from + LEAD_OF_SOUND) else {
            return false;
        };
        let is_enough = |known: &Known| match (&known.content, &known.track.kind) {
            (Content::Video(pictures), _) => pictures.is_still() || pictures.last_start(start).is_some(),
            (Content::Other(times), TrackKind::Audio { .. }) => {
                let first = times.span(0).map(|(start, _)| known.track.time_base.seconds(start));
                first.is_some_and(|first| first < start - LEAD_OF_SOUND)
            }
            (Content::Other(_), _) => true,
        };
        self.tracks.iter().all(is_enough)
    }

    /// The video that decides where parts begin and end. One with a single picture is the cover of a piece of music, if
    /// there is any.
    pub(crate) fn main(&self) -> Option<(&Known, &Arc<Pictures>)> {
        let is_sound = |known: &Known| matches!(known.track.kind, TrackKind::Audio { .. });
        let least = if self.tracks.iter().any(is_sound) { 2 } else { 1 };
        self.tracks.iter().find_map(|known| match &known.content {
            Content::Video(pictures) if pictures.list.len() >= least => Some((known, pictures)),
            _ => None,
        })
    }

    /// Seconds in front of the first packet of all tracks when they are more than a usual delay, as in recordings of
    /// streams and in pieces of one that go on counting, else nothing.
    pub(crate) fn late_start(&self) -> f64 {
        const LONGEST_DELAY: f64 = 0.1;
        let first_shown = |known: &Known| {
            let first = match &known.content {
                Content::Video(pictures) => pictures.whole().start,
                Content::Other(times) => times.span(0)?.0,
            };
            Some(known.track.time_base.seconds(first))
        };
        let starts = self.tracks.iter().filter_map(first_shown);
        let start = starts.reduce(f64::min).unwrap_or(0.0);
        if start > LONGEST_DELAY { start } else { 0.0 }
    }

    /// Seconds up to the end of the last track that is no video.
    pub(crate) fn end_of_others(&self) -> f64 {
        let ends = self.tracks.iter().filter_map(|known| match &known.content {
            Content::Video(_) => None,
            Content::Other(times) => Some(known.track.time_base.seconds(times.span_of_last()?.1)),
        });
        ends.fold(0.0, f64::max)
    }
}

impl Times {
    fn add(&mut self, start: Option<i64>, end: Option<i64>) {
        if start.is_some() {
            self.told.insert(self.starts.len());
        }
        self.starts.push(start.or(self.expected.take()));
        self.ends.push(end);
    }

    #[cfg(feature = "convert")]
    fn expect_next(&mut self, samples: u32) {
        let last = self.starts.last().copied().flatten();
        self.expected = last.map(|start| start.saturating_add(samples.into()));
    }

    fn finish(&mut self, base: TimeBase) {
        const LONGEST_GUESS: f64 = 0.02;
        /// Of the only packet of a track.
        const LONE_PACKET: f64 = 0.1;
        interpolate(&mut self.starts, (LONGEST_GUESS / base.seconds(1)) as i64);
        // a file may play less than what the packets in front of the last one hold
        if let (Some(Some(start)), Some(end)) = (self.starts.last(), self.ends.last_mut()) {
            *end = end.filter(|end| end > start);
        }
        // the last packet has no next one that would tell when it is over
        if let [.., Some(before), Some(last)] = self.starts[..]
            && let Some(end @ None) = self.ends.last_mut()
        {
            *end = Some(last.saturating_add(last.saturating_sub(before).max(0)));
        }
        if let ([Some(only)], [end @ None]) = (&self.starts[..], &mut self.ends[..]) {
            *end = Some(only.saturating_add((LONE_PACKET / base.seconds(1)) as i64));
        }
    }

    /// When a packet begins and ends.
    pub(crate) fn span(&self, index: usize) -> Option<(i64, i64)> {
        let start = (*self.starts.get(index)?)?;
        let next = self.starts.get(index + 1).copied().flatten();
        let end = self.ends.get(index).copied().flatten().or(next);
        Some((start, end.unwrap_or(start).max(start)))
    }

    /// Packets for which another one comes at the same time.
    pub(crate) fn replaced(&self) -> BTreeSet<usize> {
        let pairs = self.starts.windows(2).enumerate();
        let replaced = pairs.filter(|(_, pair)| matches!(pair, [Some(time), Some(next)] if time == next));
        replaced.map(|(index, _)| index).collect()
    }

    pub(crate) fn count(&self) -> usize {
        self.starts.len()
    }

    pub(crate) fn span_of_last(&self) -> Option<(i64, i64)> {
        self.span(self.starts.len().checked_sub(1)?)
    }

    /// Packets of a part of the time line. `before` tells how much earlier they may begin than the part, any time when
    /// the container can hide what is too early.
    pub(crate) fn sound(&self, old: &Range<i64>, before: i64) -> Range<usize> {
        /// Decoders need the packet before to show one right from its start.
        const LEAD: usize = 1;
        let middle = |index: usize| self.span(index).map_or(0, |(start, end)| start.midpoint(end));
        let count = self.starts.len();
        // sorted but for damage, where any place is as good as another
        let shown = (0..count).find(|&index| self.span(index).is_some_and(|(_, end)| end > old.start));
        let mut first = shown.unwrap_or(count);
        if before == i64::MAX {
            first = first.saturating_sub(LEAD);
        } else {
            let earliest = old.start.saturating_sub(before);
            let is_too_early = |index: &usize| {
                middle(*index) < old.start && self.span(*index).is_some_and(|(start, _)| start < earliest)
            };
            first += (first..count).take_while(is_too_early).count();
            // what an encoder put in front of the sound to begin with stays with the beginning
            if first == LEAD && !is_too_early(&0) {
                first = 0;
            }
        }
        let end = (first..count).find(|&index| middle(index) >= old.end);
        first..end.unwrap_or(count)
    }

    /// Packets that are shown for some time of the part.
    pub(crate) fn overlapping(&self, old: &Range<i64>) -> Range<usize> {
        let overlaps = |&index: &usize| {
            self.span(index)
                .is_some_and(|(start, end)| start < old.end && (end > old.start || start >= old.start))
        };
        let mut found = (0..self.starts.len()).filter(overlaps);
        let Some(first) = found.next() else { return 0..0 };
        first..found.next_back().unwrap_or(first) + 1
    }
}
