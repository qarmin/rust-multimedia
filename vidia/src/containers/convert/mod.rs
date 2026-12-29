//! A file of one container from the packets of another. The new file begins as an empty one of its kind with the right
//! tracks, which its own demuxer reads and writes like any other.

mod copying;
mod cropping;
mod framer;
mod labels;
mod own_names;
mod records;
mod settings;
mod sound;
mod styled;
mod text;
mod video;

use std::{borrow::Cow, collections::VecDeque, path::PathBuf};

pub(crate) use copying::{Copying, Shown};
use framer::{Clock, Framer, Piece, Samples};
pub(crate) use labels::{Chapter, Label, Story};
pub(super) use labels::{Language, Note, Topic, guessed_text};
#[cfg(feature = "smart-cut")]
pub(crate) use records::{avc_record, hevc_record};
pub(crate) use settings::SoundSettings;
pub(super) use settings::{Law, Pcm, PcmValue};
pub(super) use sound::{SoundCodec, SoundFormat, flac_metadata};
pub(crate) use styled::{text_of_cue, without_marks};
use text::TextWay;
pub(crate) use text::{MOST_TEXT, TextFormat, text_of};
#[cfg(feature = "transcode")]
pub(crate) use video::hdr_of;
use video::orientation_of;
pub(crate) use video::{CopiedVideo, Look};

use super::{
    output::Room,
    rewrite::{self, BoxedRewrite, BoxedWriter, Changes, Grain, NewPacket, NewVideo, Writer},
};
use crate::{
    edit::Subtitle,
    error::{Error, Result},
    format::ContainerFormat,
    limits::{Cancel, Limits},
    media::{Orientation, TimeBase, Track, TrackKind},
};

/// A track of the new file.
pub(super) enum NewKind<'n> {
    Video(&'n NewVideo, Orientation),
    Sound(&'n SoundFormat),
    Text,
}

#[derive(Debug, Clone)]
enum Content {
    Video,
    Sound(SoundFormat),
    Text(TextFormat),
}

impl Content {
    const fn sound(&self) -> Option<&SoundFormat> {
        match self {
            Self::Sound(sound) => Some(sound),
            Self::Video | Self::Text(_) => None,
        }
    }
}

pub(super) struct NewTrack<'n> {
    pub(super) number: u32,
    /// Ticks in a second.
    pub(super) scale: u32,
    pub(super) kind: NewKind<'n>,
    pub(super) label: &'n Label,
}

#[derive(Debug, Clone)]
struct Stream {
    /// Number in the old file.
    track: u32,
    base: TimeBase,
    content: Content,
    /// Pictures a second as the old file states them.
    rate: Option<f64>,
    label: Label,
}

/// How the packets of a file get into another container.
#[derive(Debug, Clone)]
pub(crate) struct Conversion {
    format: ContainerFormat,
    orientation: Orientation,
    streams: Vec<Stream>,
    story: Story,
    /// Tracks that the new file does not have, as they are neither the video nor sound nor plain text.
    pub(crate) lost: Vec<u32>,
    added: Option<Added>,
}

/// Subtitles that the old file does not have.
#[derive(Debug, Clone)]
struct Added {
    /// A number that no track of the old file has.
    track: u32,
    subtitles: Vec<Subtitle>,
}

/// Ticks in a second of tracks of text.
const MILLISECONDS: u32 = 1000;

impl Conversion {
    /// For one video, all sound and the subtitles of a file that are only text, with a track of more subtitles unless they
    /// are empty.
    pub(crate) fn new(
        demuxer: &BoxedRewrite<'_>,
        format: ContainerFormat,
        video: &Track,
        dropped: &[u32],
        subtitles: &[Subtitle],
    ) -> Result<Self> {
        if !matches!(format, ContainerFormat::Mp4 | ContainerFormat::Matroska) {
            return Err(no_new_file(format));
        }
        let mut streams = Vec::new();
        let mut lost = Vec::new();
        let story = demuxer.story();
        let tracks = demuxer.info().tracks.iter();
        for track in tracks.filter(|track| !dropped.contains(&track.id)) {
            let content = if track.id == video.id {
                Content::Video
            } else if let Some(text) = demuxer.text_format(track.id) {
                if text == TextFormat::Chapters {
                    if story.chapters.is_empty() {
                        lost.push(track.id);
                    }
                    continue;
                }
                Content::Text(text)
            } else if let Some(sound) = SoundFormat::find(track, demuxer) {
                Content::Sound(sound)
            } else if matches!(track.kind, TrackKind::Audio { .. }) {
                let what = format!("copying the sound of track {} into {format}", track.id);
                return Err(Error::Unsupported(what));
            } else {
                lost.push(track.id);
                continue;
            };
            streams.push(Stream {
                track: track.id,
                base: track.time_base,
                content,
                rate: track.nominal_frame_rate.filter(|rate| rate.is_normal() && *rate > 0.0),
                label: demuxer.label(track.id),
            });
        }
        let is_free = |number: &u32| demuxer.info().tracks.iter().all(|track| track.id != *number);
        let free = (0..=u32::MAX).rev().find(is_free).filter(|_| !subtitles.is_empty());
        let added = free.map(|track| Added {
            track,
            subtitles: subtitles.to_vec(),
        });
        streams.extend(added.iter().map(|added| Stream {
            track: added.track,
            base: TimeBase::new(1, MILLISECONDS),
            content: Content::Text(TextFormat::Plain),
            rate: None,
            label: Label::default(),
        }));
        Ok(Self {
            format,
            orientation: orientation_of(video),
            streams,
            story,
            lost,
            added,
        })
    }

    /// Ticks in a second of the new track.
    fn scale(&self, stream: &Stream) -> u32 {
        match (&self.format, &stream.content) {
            (ContainerFormat::Matroska, _) | (_, Content::Text(_)) => MILLISECONDS,
            (_, Content::Sound(sound)) => sound.rate.max(1),
            (_, Content::Video) => video_scale(stream.base),
        }
    }

    /// The new subtitles in rising order, at their times in the new file.
    fn added_packets(&self, changes: &Changes) -> VecDeque<NewPacket<'static>> {
        let ticks = |seconds: f64| (seconds * f64::from(MILLISECONDS)).round() as i64;
        let Some(Added { track, subtitles }) = &self.added else {
            return VecDeque::new();
        };
        let packets = subtitles.iter().filter_map(|subtitle| {
            let place = changes.place(&(subtitle.start.as_secs_f64()..subtitle.end.as_secs_f64()))?;
            let text = Cow::Owned(subtitle.text.clone().into_bytes());
            let mut packet = plain_packet(*track, ticks(place.start), text);
            packet.details.end = Some(ticks(place.end));
            Some(packet)
        });
        let mut packets: Vec<_> = packets.collect();
        packets.sort_by_key(|packet| packet.pts);
        packets.into()
    }

    /// The new file without a packet.
    pub(crate) fn empty_file(&self, video: &NewVideo, changes: &Changes) -> Result<Vec<u8>> {
        let tracks: Vec<_> = (1..)
            .zip(&self.streams)
            .map(|(number, stream)| NewTrack {
                number,
                scale: self.scale(stream),
                kind: match &stream.content {
                    Content::Video => NewKind::Video(video, self.orientation),
                    Content::Sound(sound) => NewKind::Sound(sound),
                    Content::Text(_) => NewKind::Text,
                },
                label: &stream.label,
            })
            .collect();
        let story = self.story.moved(changes);
        match self.format {
            #[cfg(feature = "mkv")]
            ContainerFormat::Matroska => super::mkv::empty_file(&tracks, &story),
            #[cfg(feature = "mp4")]
            ContainerFormat::Mp4 => super::mp4::empty_file(&tracks, &story),
            format => Err(Error::Unsupported(format!(
                "writing a new file of the container {format}"
            ))),
        }
    }

    /// Takes packets of the old file for the new one, which begins as this empty one.
    pub(crate) fn writer<'a>(
        &self,
        empty: &'a [u8],
        changes: &Changes,
        video: &NewVideo,
        copied: Option<(&CopiedVideo, Option<PathBuf>)>,
    ) -> Result<BoxedWriter<'a>> {
        let demuxer = rewrite::open(empty, Limits::default(), &Cancel::default())?;
        let number = (1..)
            .zip(&self.streams)
            .find(|(_, stream)| matches!(stream.content, Content::Video))
            .map_or(0, |(number, _)| number);
        let changes = Changes {
            parts: changes.parts.clone(),
            ..Changes::default()
        };
        let video = NewVideo {
            track: number,
            ..video.clone()
        };
        let streams = (1..).zip(&self.streams).map(|(number, stream)| Channel {
            number,
            track: stream.track,
            base: stream.base,
            scale: self.scale(stream),
            rate: stream.content.sound().map(|sound| sound.rate),
            framer: stream.content.sound().and_then(SoundFormat::framer),
            clock: stream.content.sound().and_then(SoundFormat::clock),
            grain: stream.content.sound().and_then(SoundFormat::grain),
            lead: stream.content.sound().map_or(0, |sound| sound.lead.into()),
            text: match stream.content {
                Content::Text(from) if self.format == ContainerFormat::Mp4 => {
                    Some(TextWay::new(from, TextFormat::Timed))
                }
                Content::Text(from) => Some(TextWay::new(from, TextFormat::Plain)),
                Content::Video | Content::Sound(_) => None,
            },
            fills_gaps: self.format == ContainerFormat::Mp4,
            first_length: stream
                .rate
                .filter(|_| self.format == ContainerFormat::Mp4)
                .map(|rate| (f64::from(self.scale(stream)) / rate).round() as i64),
        });
        Ok(Box::new(Converter {
            channels: streams.collect(),
            copying: copied.as_ref().map(|(video, _)| video.copying()),
            room: Room::new(copied.and_then(|(_, place)| place)),
            silence_left: MOST_SILENCE,
            text_left: MOST_TEXT,
            added: self.added_packets(&changes),
            inner: demuxer.writer_with(&changes, &video)?,
        }))
    }
}

fn no_new_file(format: ContainerFormat) -> Error {
    Error::Unsupported(format!("writing a new file of the container {format}"))
}

/// The way of the packets of one track.
struct Channel {
    track: u32,
    base: TimeBase,
    number: u32,
    scale: u32,
    /// Samples a second.
    rate: Option<u32>,
    framer: Option<Framer>,
    clock: Option<(Clock, Samples)>,
    /// Of sound that is not coded.
    grain: Option<Grain>,
    /// Samples taken off all times.
    lead: i64,
    text: Option<TextWay>,
    /// Sound that is not coded has no gaps in the new file, silence takes their place.
    fills_gaps: bool,
    /// Of the first picture in new ticks, for a video without a second one that would tell when it is over.
    first_length: Option<i64>,
}

struct Converter<'a> {
    channels: Vec<Channel>,
    /// The video is one of the old file.
    copying: Option<Copying>,
    room: Room,
    /// Bytes that gaps in uncompressed sound may still take, as damaged times could ask for any number.
    silence_left: usize,
    /// Bytes that subtitles may still take.
    text_left: usize,
    /// Subtitles that wait for their time.
    added: VecDeque<NewPacket<'static>>,
    inner: BoxedWriter<'a>,
}

const MOST_SILENCE: usize = 1 << 27;

/// Ticks in a second that hold the times of a video in MP4. The distance from decoding to showing has 32 bits there, so
/// they may not be too fine.
fn video_scale(base: TimeBase) -> u32 {
    const FINEST: u32 = 100_000;
    /// The clock of MPEG.
    const USUAL: u32 = 90_000;
    let (mut divisor, mut rest) = (base.denominator, base.numerator);
    while rest != 0 {
        (divisor, rest) = (rest, divisor % rest);
    }
    let scale = base.denominator / divisor.max(1);
    if (1..=FINEST).contains(&scale) { scale } else { USUAL }
}

/// Old ticks in units of which there are so many in a second.
fn converted(ticks: i64, base: TimeBase, scale: u32) -> i64 {
    let whole = i128::from(ticks) * i128::from(base.numerator) * i128::from(scale);
    let divisor = i128::from(base.denominator.max(1));
    let rounded = (whole + divisor / 2).div_euclid(divisor);
    i64::try_from(rounded).unwrap_or(if ticks < 0 { i64::MIN } else { i64::MAX })
}

impl<'a> Writer<'a> for Converter<'a> {
    fn add(&mut self, packet: NewPacket<'a>) -> Result<()> {
        if !self.added.is_empty() {
            let channel = self.channels.iter().find(|channel| channel.track == packet.track);
            let time = channel.zip(packet.dts.or(packet.pts));
            if let Some(seconds) = time.map(|(channel, time)| channel.base.seconds(time)) {
                self.add_until(seconds)?;
            }
        }
        self.convert(packet)
    }

    fn finished_part(&mut self) -> Option<super::Output<'a>> {
        self.inner.finished_part()
    }

    fn spill(&mut self, spill: &std::sync::Arc<super::output::Spill>) -> Result<()> {
        self.inner.spill(spill)
    }

    fn finish(mut self: Box<Self>) -> Result<super::Output<'a>> {
        self.add_until(f64::INFINITY)?;
        self.inner.finish()
    }
}

impl<'a> Converter<'a> {
    /// The new subtitles that begin up to this second of the new file.
    fn add_until(&mut self, seconds: f64) -> Result<()> {
        let base = TimeBase::new(1, MILLISECONDS);
        let is_due = |packet: &NewPacket<'_>| packet.pts.is_none_or(|pts| base.seconds(pts) <= seconds);
        while self.added.front().is_some_and(is_due) {
            if let Some(packet) = self.added.pop_front() {
                self.convert(packet)?;
            }
        }
        Ok(())
    }

    fn convert(&mut self, packet: NewPacket<'a>) -> Result<()> {
        let mut channels = self.channels.iter_mut().enumerate();
        let Some((index, channel)) = channels.find(|(_, channel)| channel.track == packet.track) else {
            return Ok(());
        };
        let to_scale = |ticks: i64| converted(ticks, channel.base, channel.scale);
        if let Some(text) = &mut channel.text {
            let left = self.text_left.checked_sub(packet.data.len());
            self.text_left = left.ok_or(Error::LimitExceeded {
                what: "text of subtitles",
                limit: MOST_TEXT as u64,
            })?;
            for packet in text.convert(&packet.in_track(channel.number, to_scale)) {
                self.inner.add(packet)?;
            }
            return Ok(());
        }
        let Some(rate) = channel.rate else {
            let Some(copying) = &mut self.copying else {
                return self.inner.add(packet.in_track(channel.number, to_scale));
            };
            for packet in copying.next(packet)? {
                let bytes = if matches!(packet.data, Cow::Owned(_)) {
                    packet.data.len()
                } else {
                    0
                };
                let mut packet = packet.in_track(channel.number, to_scale);
                let end = packet.pts.zip(channel.first_length.take());
                let end = end.map(|(start, length)| start.saturating_add(length));
                packet.details.end = packet.details.end.or(end);
                self.inner.add(packet)?;
                if let Some(spill) = self.room.hold(bytes)? {
                    self.inner.spill(spill)?;
                }
            }
            return Ok(());
        };
        // GStreamer marks a gap in sound with an empty block, which other containers would show as a broken packet
        if packet.data.is_empty() {
            if let (Some((clock, _)), None) = (&mut channel.clock, channel.grain) {
                clock.forget();
            }
            return Ok(());
        }
        let lead = channel.lead;
        let to_samples = |ticks: i64| converted(ticks, channel.base, rate).saturating_sub(lead);
        let of_samples = |samples: i64| converted(samples, TimeBase::new(1, rate), channel.scale);
        // where the packet would begin and end if nothing of it was cut off
        let time = packet.pts.map(|pts| to_samples(pts.saturating_sub(packet.unwanted.0)));
        if let Some(framer) = &mut channel.framer {
            let begin = packet
                .pts
                .filter(|_| packet.unwanted.0 != 0)
                .map_or(i64::MIN, to_samples);
            let end = packet.details.end.filter(|_| packet.unwanted.1 != 0);
            let frames = framer.add(&Piece {
                data: &packet.data,
                time,
                wanted: (begin, end.map_or(i64::MAX, to_samples)),
                is_spliced: packet.is_spliced,
            });
            for (time, data) in frames {
                self.inner
                    .add(plain_packet(channel.number, of_samples(time), Cow::Owned(data)))?;
            }
            return Ok(());
        }
        if let Some(grain) = channel.grain {
            let mut packet = packet.in_track(channel.number, to_samples);
            packet.trim(grain);
            return self.add_uncompressed(packet, grain, index);
        }
        let time = channel.clock.as_mut().map_or(time, |(clock, samples)| {
            let mut count = samples.of(&packet.data, time);
            if packet.is_spliced {
                clock.forget();
                if let (Samples::Vorbis(_), Some(start), Some(end)) = (samples, time, packet.details.end) {
                    let end = to_samples(end.saturating_add(packet.unwanted.1));
                    count = u32::try_from(end.saturating_sub(start)).ok().or(count);
                }
            }
            Some(clock.tick(time, count))
        });
        self.inner
            .add(plain_packet(channel.number, of_samples(time.unwrap_or(0)), packet.data))
    }

    /// Adds sound of which every sample can be taken for itself, whose times are samples here.
    fn add_uncompressed(&mut self, mut packet: NewPacket<'a>, grain: Grain, index: usize) -> Result<()> {
        /// The part of a second that rounded times may be wrong.
        const ROUNDING: u64 = 400;
        let Some(channel) = self.channels.get_mut(index) else {
            return Ok(());
        };
        let Some((clock, samples)) = channel.clock.as_mut() else {
            return Ok(());
        };
        let expected = clock.expected();
        let is_near = |expected: i64| {
            let distance = packet.pts.map_or(0, |pts| pts.abs_diff(expected));
            distance <= u64::from(channel.rate.unwrap_or(1)) / ROUNDING
        };
        if packet.is_spliced && !expected.is_some_and(is_near) {
            clock.forget();
        }
        let mut time = clock.tick(packet.pts, samples.of(&packet.data, packet.pts));
        if let Some(expected) = expected.filter(|_| channel.fills_gaps) {
            let gap = usize::try_from(time.saturating_sub(expected)).unwrap_or(0);
            let silence = gap.saturating_mul(grain.bytes);
            self.silence_left = self
                .silence_left
                .checked_sub(silence)
                .ok_or_else(|| Error::Unsupported("uncompressed sound with long gaps in MP4".to_owned()))?;
            if silence > 0 {
                let mut filled = vec![0; silence];
                filled.extend_from_slice(&packet.data);
                packet.data = Cow::Owned(filled);
            }
            time = expected;
            clock.forget();
            clock.tick(Some(time), samples.of(&packet.data, Some(time)));
        }
        let rate = TimeBase::new(1, channel.rate.unwrap_or(1));
        let of_samples = |samples: i64| converted(samples, rate, channel.scale);
        let end = time.saturating_add_unsigned((packet.data.len() / grain.bytes.max(1)) as u64);
        let mut packet = plain_packet(channel.number, of_samples(time), packet.data);
        packet.details.end = channel.fills_gaps.then(|| of_samples(end));
        self.inner.add(packet)
    }
}

fn plain_packet(track: u32, time: i64, data: Cow<'_, [u8]>) -> NewPacket<'_> {
    NewPacket {
        track,
        key: true,
        pts: Some(time),
        dts: Some(time),
        config: None,
        data,
        details: rewrite::Details::default(),
        unwanted: (0, 0),
        is_spliced: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_of_mp4_fit_their_fields() {
        let scale = |numerator, denominator| video_scale(TimeBase::new(numerator, denominator));
        assert_eq!(scale(1_000_000, 1_000_000_000), 1000);
        assert_eq!(scale(1, 1_000_000_000), 90_000);
        assert_eq!(scale(1001, 30_000), 30_000);
        assert_eq!((scale(0, 1), scale(1, 0)), (1, 90_000));
    }
}
