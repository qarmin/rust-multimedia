//! Files that are nothing but frames whose headers tell their length, such as MP3.

mod start;
#[cfg(feature = "mpegts")]
mod told;
mod walker;

use alloc::{borrow::Cow, boxed::Box, format, vec, vec::Vec};

pub(crate) use self::walker::Syntax;
pub(super) use self::{
    start::{Start, mend},
    walker::{Frame, Step, Walker},
};
use super::{ContainerFormat, Demuxer};
use crate::{
    error::{Error, Result},
    input::Input,
    media::{Packet, TimeBase, Track, Trim},
    problem::{Problem, Problems},
};

/// Ticks in a second. Every sample rate of these formats divides it, so times stay exact when the rate changes.
const TICKS: u32 = 28_224_000;
const TRACK_ID: u32 = 0;
/// Frames between two entries of the index, which grows while the file is read.
const INDEX_STEP: u64 = 64;

/// What comes in front of the frames and how many of their samples are played.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Extent {
    /// Samples at the start that only the encoder and the decoder need.
    pub(super) delay: u32,
    /// Samples to be played, when the file tells.
    pub(super) samples: Option<u64>,
    /// Samples behind them that only fill up the last frames.
    pub(super) padding: u32,
}

#[derive(Debug, Clone, Copy)]
struct Place {
    offset: u64,
    /// Time of the next frame in ticks, 0 where the first sample to be played is.
    time: i64,
    frames: u64,
    #[cfg(feature = "mpegts")]
    told: told::Told,
}

#[derive(Debug)]
pub(crate) struct FramedDemuxer<'a, S: Syntax> {
    input: Input<'a>,
    format: ContainerFormat,
    tracks: [Track; 1],
    walker: Walker<S>,
    /// Time behind the last sample to be played, when the file tells.
    announced_end: Option<i64>,
    /// Time behind the last frame that the file tells of, which may only hold what fills it up.
    padding_end: i64,
    first: S::Header,
    next: Place,
    /// Places in the order of the file, the first is the start.
    index: Vec<Place>,
    /// Set when the last problem of the file was reported.
    is_finished: bool,
    problems: Problems,
}

/// A frame and its time.
struct Found<H> {
    offset: u64,
    time: i64,
    duration: i64,
    frame: Frame<H>,
}

impl<'a, S: Syntax> FramedDemuxer<'a, S> {
    /// `first` is the first frame of sound, at `start`; `extent` is what the file tells about its length, which is counted when it does not, unless the end of a stream is not known.
    pub(super) fn new(
        input: Input<'a>,
        (format, walker): (ContainerFormat, Walker<S>),
        (start, first): (u64, S::Header),
        extent: Extent,
        problems: Problems,
    ) -> Result<Self> {
        let is_endless = walker.end() == u64::MAX;
        let track = Track {
            coded_bytes: (!is_endless).then(|| walker.end().saturating_sub(start)),
            samples: extent.samples,
            ..track_of(walker.syntax(), &first)
        };
        let ticks = |samples: u64| {
            track
                .time_base
                .ticks_of_samples(samples.cast_signed(), track.sample_rate)
        };
        let place = Place {
            offset: start,
            time: -ticks(u64::from(extent.delay)),
            frames: 0,
            #[cfg(feature = "mpegts")]
            told: told::Told::default(),
        };
        let announced_end = extent.samples.map(ticks);
        let padding_end = announced_end
            .unwrap_or(0)
            .saturating_add(ticks(u64::from(extent.padding)));
        let mut demuxer = Self {
            input,
            format,
            walker,
            announced_end,
            padding_end,
            tracks: [track],
            first,
            next: place,
            index: vec![place],
            is_finished: false,
            problems,
        };
        if extent.samples.is_none() && !is_endless {
            if demuxer.input.may_estimate(demuxer.walker.end() - start) {
                demuxer.input.note_estimate();
                demuxer.estimate_samples()?;
            } else {
                demuxer.count_samples()?;
            }
        }
        Ok(demuxer)
    }

    #[cfg(feature = "repair")]
    pub(crate) const fn input(&mut self) -> &mut Input<'a> {
        &mut self.input
    }

    #[cfg(feature = "aac")]
    pub(super) const fn track_mut(&mut self) -> &mut Track {
        &mut self.tracks[0]
    }

    #[cfg(feature = "repair")]
    pub(crate) const fn track(&self) -> &Track {
        &self.tracks[0]
    }

    /// Time of the next frame, in ticks.
    #[cfg(feature = "repair")]
    pub(crate) const fn next_time(&self) -> i64 {
        self.next.time
    }

    /// Where the frames end, in front of the tags.
    #[cfg(all(
        feature = "repair",
        any(
            feature = "aac",
            feature = "ac3",
            feature = "dts",
            feature = "sbc",
            feature = "truehd"
        )
    ))]
    pub(crate) const fn end(&self) -> u64 {
        self.walker.end()
    }

    /// Length that the header of the last frame tells.
    #[cfg(all(
        feature = "repair",
        any(
            feature = "mp3",
            feature = "ac3",
            feature = "dts",
            feature = "sbc",
            feature = "truehd"
        )
    ))]
    pub(crate) fn last_bytes(&self) -> usize {
        self.walker.syntax().bytes(&self.walker.last())
    }

    /// Length that a header tells.
    #[cfg(all(feature = "repair", feature = "mp3"))]
    pub(crate) fn frame_bytes(&self, header: &S::Header) -> usize {
        self.walker.syntax().bytes(header)
    }

    /// Walks over all headers.
    fn count_samples(&mut self) -> Result<()> {
        let start = self.next;
        let reported = core::mem::take(&mut self.problems);
        loop {
            match self.advance() {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(error) if error.is_damage() => {}
                Err(error) => return Err(error),
            }
        }
        let track = &mut self.tracks[0];
        let samples = track.time_base.to_samples(self.next.time, track.sample_rate);
        track.samples = Some(u64::try_from(samples).unwrap_or(0));
        self.problems = reported;
        self.go_to(start);
        Ok(())
    }

    /// Looks at some frames in places all over the file.
    fn estimate_samples(&mut self) -> Result<()> {
        const PLACES: u64 = 32;
        const FRAMES: usize = 32;
        let start = self.next;
        let len = self.walker.end() - start.offset;
        let (mut ratios, mut places) = (0.0, 0_u32);
        for place in 0..PLACES {
            self.walker.restart(self.first);
            let from = start.offset + len / PLACES * place;
            let Some(mut offset) = self.walker.find(&mut self.input, from)? else {
                continue;
            };
            let (first, mut time) = (offset, 0);
            for _ in 0..FRAMES {
                let Step::Frame(frame) = self.walker.step(&mut self.input, offset)? else {
                    break;
                };
                offset += frame.bytes as u64;
                time += duration(self.walker.syntax(), &frame.header);
            }
            if offset > first {
                ratios += time as f64 / (offset - first) as f64;
                places += 1;
            }
        }
        let time = start
            .time
            .saturating_add((ratios / f64::from(places.max(1)) * len as f64) as i64);
        let track = &mut self.tracks[0];
        let samples = track.time_base.to_samples(time, track.sample_rate);
        track.samples = u64::try_from(samples).ok().filter(|_| places > 0);
        self.go_to(start);
        Ok(())
    }

    fn go_to(&mut self, place: Place) {
        self.next = place;
        self.is_finished = false;
        self.walker.restart(self.first);
    }

    /// Goes to the next frame. An error tells about damage in front of it.
    fn advance(&mut self) -> Result<Option<Found<S::Header>>> {
        loop {
            let place = self.next;
            let is_new = self.index.last().is_some_and(|last| last.offset < place.offset);
            if place.frames.is_multiple_of(INDEX_STEP) && is_new {
                self.index.push(place);
            }
            let at = Some(self.time_of(place.time));
            #[cfg(feature = "mpegts")]
            if let Some(time) = self.time_behind_loss(place) {
                self.next.time = time;
                let error = Error::damaged("whole frames are missing", place.offset);
                return Err(error.or_at_time(at));
            }
            match self.walker.step(&mut self.input, place.offset)? {
                Step::Frame(frame) => {
                    if S::IS_NEVER_DECODED && frame.bytes < self.walker.syntax().bytes(&frame.header) {
                        let error = Error::truncated("the last frame is not whole", place.offset);
                        self.problems.push(Problem::of_container(&error.or_at_time(at)));
                    }
                    let duration = duration(self.walker.syntax(), &frame.header);
                    self.next = Place {
                        offset: place.offset + frame.bytes as u64,
                        time: place.time.saturating_add(duration),
                        frames: place.frames + 1,
                        #[cfg(feature = "mpegts")]
                        told: place.told.behind_frame(&self.input, place.offset, place.time),
                    };
                    return Ok(Some(Found {
                        offset: place.offset,
                        time: place.time,
                        duration,
                        frame,
                    }));
                }
                Step::Foreign { bytes } => self.next.offset += bytes,
                Step::Damage { bytes, frames } => {
                    self.next.offset += bytes;
                    let lost = self.last_duration().saturating_mul(frames.cast_signed());
                    self.next.time = place.time.saturating_add(lost);
                    #[cfg(feature = "mpegts")]
                    self.ask_container(place)?;
                    let error = Error::damaged(format!("{bytes} bytes are no frame"), place.offset);
                    return Err(error.or_at_time(at));
                }
                Step::Rest { bytes } => {
                    self.next.offset += bytes;
                    if self.has_all(place.time) {
                        continue;
                    }
                    let error = Error::damaged(format!("the last {bytes} bytes are no frame"), place.offset);
                    return Err(error.or_at_time(at));
                }
                Step::End => {
                    self.finish();
                    return Ok(None);
                }
            }
        }
    }

    fn last_duration(&self) -> i64 {
        duration(self.walker.syntax(), &self.walker.last())
    }

    /// Whether the file tells its length and has reached it.
    fn has_all(&self, time: i64) -> bool {
        self.announced_end.is_some_and(|end| time >= end)
    }

    /// Notes when the file has fewer frames than it says.
    fn finish(&mut self) {
        let is_first = !core::mem::replace(&mut self.is_finished, true);
        let Some(end) = self.announced_end.filter(|_| is_first) else {
            return;
        };
        let missing = end.saturating_sub(self.next.time);
        // Some encoders count the frame with the description, too.
        if missing > self.last_duration() {
            let seconds = missing as f64 / f64::from(TICKS);
            let error = Error::truncated(format!("the last {seconds:.2} seconds are missing"), self.walker.end());
            let error = error.or_at_time(Some(self.time_of(self.next.time)));
            self.problems.push(Problem::of_container(&error));
        }
    }

    fn time_of(&self, time: i64) -> core::time::Duration {
        let track = &self.tracks[0];
        track.time_base.to_time(time, track.sample_rate)
    }
}

fn duration<S: Syntax>(syntax: &S, header: &S::Header) -> i64 {
    let rate = i64::from(syntax.sample_rate(header).max(1));
    i64::from(syntax.samples(header)) * (i64::from(TICKS) / rate)
}

fn track_of<S: Syntax>(syntax: &S, header: &S::Header) -> Track {
    Track {
        id: TRACK_ID,
        sample_rate: syntax.sample_rate(header),
        time_base: TimeBase::new(1, TICKS),
        ..syntax.track(header)
    }
}

#[cfg(feature = "aac")]
impl super::correction::SetOutput for FramedDemuxer<'_, super::adts::AdtsSyntax> {
    fn set_output(&mut self, _index: usize, sample_rate: u32, channels: crate::samples::Channels) {
        let track = &mut self.tracks[0];
        let base = track.time_base;
        let ticks = |samples: u64| base.ticks_of_samples(samples.cast_signed(), track.sample_rate);
        track.samples = track
            .samples
            .map(|samples| base.to_samples(ticks(samples), sample_rate).unsigned_abs());
        (track.sample_rate, track.channels) = (sample_rate, channels);
        // Tells the decoder the core before the first frame.
        if track.codec_config.is_empty() {
            track.codec_config = self.first.to_bytes().to_vec();
        }
    }
}

impl<S: Syntax> Demuxer for FramedDemuxer<'_, S> {
    fn format(&self) -> ContainerFormat {
        self.format
    }

    fn source_size(&self) -> u64 {
        self.input.size()
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        let Some(found) = self.advance()? else {
            return Ok(None);
        };
        let Found {
            offset,
            time,
            duration,
            frame,
        } = found;
        let mut new_track = frame.is_other_stream.then(|| {
            Box::new(Track {
                samples: None,
                coded_bytes: None,
                ..track_of(self.walker.syntax(), &frame.header)
            })
        });
        let end = time.saturating_add(duration);
        let unwanted = self.announced_end.map_or(0, |wanted| end.saturating_sub(wanted));
        // Frames behind the last announced one are played; a file made of several ones only announces its first part.
        let unwanted = if unwanted < duration {
            unwanted.max(0)
        } else if end <= self.padding_end {
            duration
        } else {
            0
        };
        let samples = i64::from(self.walker.syntax().samples(&frame.header));
        let data = self.input.exactly(offset, frame.bytes, "a frame")?;
        if let Some(track) = &mut new_track {
            self.walker.syntax().correct(track, data, &self.tracks[0]);
        }
        Ok(Some(Packet {
            track: TRACK_ID,
            offset,
            time: Some(time),
            duration: Some(duration.unsigned_abs()),
            trim: Trim {
                start: 0,
                end: (unwanted * samples / duration.max(1)) as u32,
            },
            new_track,
            data: Cow::Borrowed(data),
        }))
    }

    fn seek(&mut self, _track: u32, time: i64) -> Result<()> {
        let known = self.index.partition_point(|place| place.time <= time);
        let mut place = self.index.get(known.saturating_sub(1)).copied().unwrap_or(self.next);
        self.go_to(place);
        let reported = core::mem::take(&mut self.problems);
        loop {
            #[cfg(feature = "mpegts")]
            let told = self.next.told;
            match self.advance() {
                Ok(Some(found)) if found.time <= time => {
                    place = Place {
                        offset: found.offset,
                        time: found.time,
                        frames: self.next.frames - 1,
                        #[cfg(feature = "mpegts")]
                        told,
                    };
                }
                Ok(_) => break,
                Err(error) if error.is_damage() => {}
                Err(error) => return Err(error),
            }
        }
        self.problems = reported;
        self.go_to(place);
        Ok(())
    }

    fn take_problems(&mut self) -> Problems {
        core::mem::take(&mut self.problems)
    }
}
