//! Chooses the packets of a part and hands them to the writer of a container.

use std::{borrow::Cow, collections::VecDeque};

use super::{Cut, CutOptions, never_settles, starts_too_late};
use crate::{
    codecs,
    containers::{ContainerFormat, Demuxer},
    error::{Error, ErrorKind, Result},
    media::{Codec, Packet, TimeBase, Track},
    samples::time_to_samples,
};

/// A packet for the new file. Times are ticks of the track in the old one.
pub(super) struct Piece<'p> {
    pub(super) data: Cow<'p, [u8]>,
    pub(super) offset: u64,
    pub(super) time: i64,
    /// 0 for the first packet of Vorbis, which only prepares the next one.
    pub(super) duration: u64,
}

/// Where the packets go.
pub(super) trait Sink {
    /// Samples at the start that the new file can hold without playing them.
    fn most_hidden(&self) -> u32;

    /// Whether the new file can leave the end of its last packet unplayed.
    fn hides_end(&self) -> bool;

    /// Whether packets have times, so that a gap between them stays one.
    fn keeps_gaps(&self) -> bool {
        false
    }

    /// Packets without which the new file could not be read.
    fn least_packets(&self) -> u64 {
        1
    }

    fn add(&mut self, piece: Piece<'_>) -> Result<()>;
}

/// The packets that were chosen, in ticks of the old file.
#[derive(Debug, Clone)]
pub(super) struct Part {
    /// As it is described where the part begins.
    pub(super) track: Track,
    /// Start of the first packet.
    pub(super) first: i64,
    /// End of the last one.
    pub(super) last: i64,
    /// What is to be played.
    pub(super) start: i64,
    pub(super) end: i64,
    pub(super) wanted_start: i64,
    pub(super) wanted_end: i64,
    /// Whether nothing precedes the first packet in the old file.
    pub(super) is_from_start: bool,
    pub(super) unsettled: u64,
    pub(super) packets: u64,
}

impl Part {
    pub(super) fn samples(&self, ticks: i64) -> i64 {
        self.track.time_base.to_samples(ticks, self.track.sample_rate)
    }

    /// Samples of the new file in front of those that are played.
    pub(super) fn hidden_at_start(&self) -> u64 {
        u64::try_from(self.samples(self.start) - self.samples(self.first)).unwrap_or(0)
    }

    #[cfg(any(
        feature = "mp3",
        feature = "mp4",
        all(feature = "mpegts", any(feature = "aac", feature = "opus"))
    ))]
    pub(super) fn hidden_at_end(&self) -> u64 {
        u64::try_from(self.samples(self.last) - self.samples(self.end)).unwrap_or(0)
    }

    pub(super) fn report(&self) -> Cut {
        let samples = |ticks| u64::try_from(self.samples(ticks)).unwrap_or(0);
        Cut {
            sample_rate: self.track.sample_rate,
            wanted_start: samples(self.wanted_start),
            wanted_end: samples(self.wanted_end),
            start: samples(self.start),
            end: samples(self.end),
            unsettled: self.unsettled,
            packets: self.packets,
        }
    }
}

pub(super) fn chosen_track(demuxer: &dyn Demuxer, options: &CutOptions) -> Result<Track> {
    let mut tracks = demuxer.tracks().iter();
    let track = match options.track {
        Some(id) => tracks.find(|track| track.id == id),
        None => tracks.next(),
    };
    let track = track.ok_or_else(|| Error::new(ErrorKind::InvalidRequest, "the file has no such track"))?;
    Ok(track.clone())
}

/// Bytes of one sample of all channels when a packet can be cut between any two of them.
fn frame_bytes(track: &Track) -> Option<usize> {
    match track.codec {
        Codec::Pcm(layout) => Some(usize::from(layout.bytes) * usize::from(track.channels.count())),
        _ => None,
    }
}

/// Start and end of the wanted part in ticks of a track.
pub(super) fn wanted_ticks(track: &Track, options: &CutOptions) -> (i64, i64) {
    let ticks = |time| {
        let samples = i64::try_from(time_to_samples(time, track.sample_rate)).unwrap_or(i64::MAX);
        track.time_base.ticks_of_samples(samples, track.sample_rate)
    };
    (ticks(options.start), options.end.map_or(i64::MAX, ticks))
}

/// Hands all packets of the wanted part to a sink, and those in front of it that the decoder needs as far as the sink can hide them.
pub(super) fn select<S: Sink>(demuxer: &mut dyn Demuxer, options: &CutOptions, sink: &mut S) -> Result<Part> {
    let wanted = wanted_ticks(&chosen_track(demuxer, options)?, options);
    select_between(demuxer, options, wanted, sink)
}

/// The same with other times than those of the options, in ticks of the track.
pub(super) fn select_between<S: Sink>(
    demuxer: &mut dyn Demuxer,
    options: &CutOptions,
    (start, end): (i64, i64),
    sink: &mut S,
) -> Result<Part> {
    let mut track = chosen_track(demuxer, options)?;
    let decoder = codecs::open(&track, &options.control)?;
    // A packet of such a file is everything from one start of the decoder to the next.
    let starts_everywhere = demuxer.format() == ContainerFormat::TrueHd;
    let preroll = if starts_everywhere { 0 } else { decoder.preroll() };
    let oldest = first_time(demuxer, track.id)?;
    let can_hide = sink.most_hidden() > 0;
    let hides_end = sink.hides_end();
    let least_packets = sink.least_packets();
    let length = |samples: u32| track.time_base.ticks_of_samples(samples.into(), track.sample_rate);
    let most_hidden = length(sink.most_hidden());
    let preroll = length(preroll);
    let lead = start.saturating_sub(preroll.min(most_hidden));
    demuxer.seek(track.id, lead)?;

    let mut selection = Selection {
        sink,
        format: demuxer.format(),
        codec: track.codec,
        base: track.time_base,
        needs_two: track.codec == Codec::Vorbis,
        frame_bytes: frame_bytes(&track),
        sample_rate: track.sample_rate,
        first: None,
        last: start.max(oldest),
        packets: 0,
    };
    let mut waiting: VecDeque<Piece<'static>> = VecDeque::new();
    let mut is_known = false;
    let mut behind = i64::MAX;
    let mut is_complete = false;
    let size = demuxer.source_size();
    while let Some(packet) = demuxer.next_packet()? {
        if packet.track != track.id {
            continue;
        }
        options.control.report(packet.offset, size);
        if let Some(new) = &packet.new_track {
            let is_other =
                (new.codec, new.sample_rate, new.time_base) != (track.codec, track.sample_rate, track.time_base);
            if is_known || is_other {
                let error = Error::unsupported("cutting where the description of the sound changes");
                return Err(error.at_offset(packet.offset));
            }
            track = (**new).clone();
            selection.frame_bytes = frame_bytes(&track);
        }
        is_known = true;
        let (time, duration) = times_of(&packet)?;
        let packet_end = time.saturating_add_unsigned(duration);
        let mut piece = Piece {
            data: packet.data,
            offset: packet.offset,
            time,
            duration,
        };
        if selection.first.is_none() && packet_end <= start {
            if can_hide {
                waiting.push_back(Piece {
                    data: Cow::Owned(piece.data.into_owned()),
                    ..piece
                });
            }
            // Of Vorbis one more is needed, which gives no sound.
            let needed = usize::from(selection.needs_two);
            while waiting.get(needed).is_some_and(|piece| piece.end() <= lead) {
                waiting.pop_front();
            }
            continue;
        }
        while waiting
            .front()
            .is_some_and(|first| start.saturating_sub(first.time) > most_hidden)
        {
            waiting.pop_front();
        }
        if selection.needs_two {
            // The first packet has no sound of its own, so it takes no time.
            let next = waiting.get(1).map_or(piece.time, |second| second.time);
            if let Some(first) = waiting.front_mut() {
                (first.time, first.duration) = (next, 0);
            }
        }
        for piece in std::mem::take(&mut waiting) {
            selection.add(piece, (start, end))?;
        }
        let unwanted = track
            .time_base
            .ticks_of_samples(packet.trim.end.into(), track.sample_rate);
        shorten(&mut piece, &track);
        let sound_end = piece.end().min(packet_end.saturating_sub(unwanted));
        selection.add(piece, (start, end))?;
        if packet_end >= end {
            if !std::mem::replace(&mut is_complete, true) {
                behind = sound_end.min(end);
            }
            if selection.packets >= least_packets {
                break;
            }
        } else {
            behind = sound_end;
        }
    }
    let Selection {
        first: Some(first),
        last,
        packets,
        ..
    } = selection
    else {
        return Err(starts_too_late());
    };
    if behind <= start {
        return Err(starts_too_late());
    }
    // Nothing sounds in front of the first packet of a file or behind a gap.
    let start = start.max(first);
    let played_from = if can_hide { start } else { first };
    let is_from_start = first <= oldest;
    let settled = if is_from_start {
        first
    } else {
        first.saturating_add(preroll)
    };
    let unsettled = track
        .time_base
        .to_samples(settled.saturating_sub(played_from), track.sample_rate);
    let unsettled = u64::try_from(unsettled).unwrap_or(0);
    let played_to = if hides_end { behind } else { last };
    let length = track
        .time_base
        .to_samples(played_to.saturating_sub(played_from), track.sample_rate);
    if length <= 0 {
        return Err(starts_too_late());
    }
    Ok(Part {
        first,
        last,
        start: played_from,
        end: played_to,
        wanted_start: start,
        wanted_end: behind,
        is_from_start,
        unsettled: if !is_from_start && never_settles(track.codec) {
            length.unsigned_abs()
        } else {
            unsettled.min(length.unsigned_abs())
        },
        packets,
        track,
    })
}

/// The last packet of ALAC may tell itself that it is shorter than the container says.
fn shorten(piece: &mut Piece<'_>, track: &Track) {
    if let Some(samples) = codecs::told_samples(track.codec, &piece.data) {
        let length = track.time_base.ticks_of_samples(samples.into(), track.sample_rate);
        piece.duration = piece.duration.min(length.unsigned_abs());
    }
}

fn times_of(packet: &Packet<'_>) -> Result<(i64, u64)> {
    packet.time.zip(packet.duration).ok_or_else(|| {
        let error = Error::unsupported("cutting sound whose packets do not tell their length");
        error.at_offset(packet.offset)
    })
}

/// Time of the first packet of a track.
fn first_time(demuxer: &mut dyn Demuxer, track: u32) -> Result<i64> {
    while let Some(packet) = demuxer.next_packet()? {
        if packet.track == track {
            return Ok(times_of(&packet)?.0);
        }
    }
    Err(starts_too_late())
}

impl Piece<'_> {
    pub(super) const fn end(&self) -> i64 {
        self.time.saturating_add_unsigned(self.duration)
    }
}

struct Selection<'s, S> {
    sink: &'s mut S,
    format: ContainerFormat,
    codec: Codec,
    base: TimeBase,
    needs_two: bool,
    frame_bytes: Option<usize>,
    sample_rate: u32,
    /// Time of the first packet.
    first: Option<i64>,
    /// End of the last one, at first where it may begin.
    last: i64,
    packets: u64,
}

impl<S: Sink> Selection<'_, S> {
    fn add(&mut self, mut piece: Piece<'_>, (start, end): (i64, i64)) -> Result<()> {
        if self.first.is_none() && self.needs_two {
            piece.time = piece.end();
            piece.duration = 0;
        }
        if let Some(frame_bytes) = self.frame_bytes {
            self.trim(&mut piece, frame_bytes, (start, end));
        }
        let samples = |ticks: i64| u64::try_from(self.base.to_samples(ticks, self.sample_rate)).unwrap_or(0);
        let len = samples(i64::try_from(piece.duration).unwrap_or(i64::MAX));
        let gap = samples(piece.time.saturating_sub(self.last));
        if gap > self.format.wavering(self.codec, len, self.sample_rate) && !self.sink.keeps_gaps() {
            let error = Error::damaged("sound is missing here, a repair can fill the gap", piece.offset);
            return Err(error.at_time(self.base.to_time(self.last, self.sample_rate)));
        }
        self.first.get_or_insert(piece.time);
        self.last = piece.end();
        self.packets += if self.frame_bytes.is_some() { piece.duration } else { 1 };
        self.sink.add(piece)
    }

    /// Cuts PCM between any two samples.
    fn trim(&self, piece: &mut Piece<'_>, frame_bytes: usize, (start, end): (i64, i64)) {
        let samples = |ticks| self.base.to_samples(ticks, self.sample_rate);
        let len = piece.data.len() / frame_bytes.max(1);
        let from = samples(start.saturating_sub(piece.time)).clamp(0, len as i64);
        let to = samples(end.saturating_sub(piece.time)).clamp(from, len as i64);
        if (from, to) == (0, len as i64) {
            return;
        }
        let bytes = from as usize * frame_bytes..to as usize * frame_bytes;
        piece.offset += bytes.start as u64;
        piece.data = Cow::Owned(piece.data.get(bytes).unwrap_or_default().to_vec());
        piece.time = piece.time.max(start);
        piece.duration = self.base.ticks_of_samples(to - from, self.sample_rate).unsigned_abs();
    }
}
