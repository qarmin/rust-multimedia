//! MP4 (ISO/IEC 14496-12 and 14496-14), M4A and QuickTime, also in fragments.

mod boxes;
mod entry;
mod fragments;
mod movie;
pub(super) mod remains;
mod tables;
#[cfg(feature = "repair")]
pub(crate) mod writer;

use std::borrow::Cow;

use self::tables::Cursor;
#[cfg(feature = "repair")]
pub(crate) use self::{movie::Edit, remains::Remains};
pub(crate) use self::{movie::SoundTrack, remains::has_ending, tables::SampleTable};
#[cfg(feature = "repair")]
pub(crate) use super::apple::MPEG_1_AUDIO;
use super::{ContainerFormat, Demuxer};
use crate::{
    error::{Error, Result},
    input::Input,
    media::{Codec, Packet, Track, Trim},
    problem::{Problem, Problems},
};

/// Samples of one channel in a packet of PCM.
const PCM_PACKET_SAMPLES: u64 = 4096;

#[derive(Debug)]
struct Stream {
    table: SampleTable,
    cursor: Cursor,
    /// Time of the first sample that is played, in ticks.
    start: i64,
    /// Length of the sound that is played, in ticks.
    played: i64,
    /// Samples of one channel of every packet.
    packet_samples: Option<u32>,
    is_pcm: bool,
}

#[derive(Debug)]
pub(crate) struct Mp4Demuxer<'a> {
    input: Input<'a>,
    tracks: Vec<Track>,
    streams: Vec<Stream>,
    problems: Problems,
    /// Bodies of the boxes with sound.
    #[cfg(feature = "repair")]
    media: Vec<std::ops::Range<u64>>,
}

impl<'a> Mp4Demuxer<'a> {
    pub(crate) fn open(mut input: Input<'a>, start: u64) -> Result<Self> {
        /// HEIF, AVIF, JPEG 2000 and JPEG XS, which have the boxes of MP4 but no `moov`.
        const PICTURES: [[u8; 4]; 13] = [
            *b"avif", *b"avis", *b"heic", *b"heix", *b"heim", *b"heis", *b"hevc", *b"hevx", *b"mif1", *b"mif2",
            *b"msf1", *b"j2ki", *b"jpeg",
        ];
        const QUICKTIME: [u8; 4] = *b"qt  ";
        let size = input.size();
        let mut problems = Problems::default();
        let parts = boxes::all(&mut input, start..size)?;
        let brand: Option<[u8; 4]> = match parts.first().filter(|part| part.kind == *b"ftyp") {
            Some(kind) => Some(kind.read(&mut input, "the type of the file")?.array()?),
            None => None,
        };
        let is_quicktime = brand.is_none_or(|brand| brand == QUICKTIME);
        let Some(movie) = parts.iter().find(|part| part.kind == *b"moov") else {
            if brand.is_some_and(|brand| PICTURES.contains(&brand)) {
                return Err(Error::unsupported("a picture instead of sound"));
            }
            let message = "the description of the sound (moov) is missing";
            return Err(Error::truncated(message, size));
        };
        if movie.missing > 0 {
            let error = Error::truncated("the description of the sound (moov) is cut off", size);
            problems.push(Problem::of_container(&error));
        }
        let mut sound = movie::read_tracks(&mut input, &movie.body, is_quicktime)?;
        if sound.is_empty() {
            return Err(Error::unsupported("the file has no track of sound"));
        }
        let fragments: Vec<_> = parts.iter().filter(|part| part.kind == *b"moof").cloned().collect();
        fragments::read(&mut input, &movie.body, &fragments, &mut sound)?;
        let (tracks, streams) = (0..).zip(sound).map(|(id, track)| describe(id, track)).unzip();
        #[cfg_attr(
            not(any(feature = "aac", feature = "ac3")),
            expect(unused_mut, reason = "only AAC and AC-3 may turn out to be something else")
        )]
        let mut demuxer = Self {
            input,
            tracks,
            streams,
            problems,
            #[cfg(feature = "repair")]
            media: parts
                .iter()
                .filter(|part| part.kind == *b"mdat")
                .map(|part| part.body.clone())
                .collect(),
        };
        #[cfg(any(feature = "aac", feature = "ac3"))]
        super::correction::correct_tracks(&mut demuxer)?;
        Ok(demuxer)
    }
}

#[cfg(feature = "cut")]
impl<'a> Mp4Demuxer<'a> {
    pub(crate) const fn input(&mut self) -> &mut Input<'a> {
        &mut self.input
    }
}

#[cfg(feature = "repair")]
impl Mp4Demuxer<'_> {
    pub(crate) fn media(&self) -> &[std::ops::Range<u64>] {
        &self.media
    }
}

#[cfg(feature = "repair")]
impl SoundTrack {
    /// As the demuxer describes it.
    pub(crate) fn describe(self) -> Track {
        describe(0, self).0
    }
}

fn describe(id: u32, sound: SoundTrack) -> (Track, Stream) {
    let SoundTrack {
        entry,
        time_base,
        table,
        edit,
        ..
    } = sound;
    let start = edit.start.min(table.end());
    let end = edit.end.map_or(table.end(), |end| end.min(table.end()));
    let played = end.saturating_sub(start);
    let samples = time_base.to_samples(played, entry.sample_rate);
    let track = Track {
        id,
        codec: entry.codec,
        sample_rate: entry.sample_rate,
        channels: entry.channels,
        sample_format: entry.sample_format,
        time_base,
        samples: Some(u64::try_from(samples).unwrap_or(0)),
        coded_bytes: Some(table.bytes()),
        codec_config: entry.codec_config,
    };
    let stream = Stream {
        cursor: table.at(0),
        table,
        start,
        played,
        packet_samples: entry.packet_samples,
        is_pcm: matches!(entry.codec, Codec::Pcm(_)),
    };
    (track, stream)
}

#[cfg(any(feature = "aac", feature = "ac3"))]
impl super::correction::SetOutput for Mp4Demuxer<'_> {
    fn set_output(&mut self, index: usize, sample_rate: u32, channels: crate::samples::Channels) {
        let (Some(track), Some(stream)) = (self.tracks.get_mut(index), self.streams.get_mut(index)) else {
            return;
        };
        if track.codec == Codec::Aac {
            let factor = sample_rate / track.sample_rate.max(1);
            stream.packet_samples = stream.packet_samples.map(|samples| samples.saturating_mul(factor));
        }
        (track.sample_rate, track.channels) = (sample_rate, channels);
        track.samples = u64::try_from(track.time_base.to_samples(stream.played, sample_rate)).ok();
    }
}

impl Demuxer for Mp4Demuxer<'_> {
    fn format(&self) -> ContainerFormat {
        ContainerFormat::Mp4
    }

    fn source_size(&self) -> u64 {
        self.input.size()
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        // In the order of the file, which is how the tracks are meant to be read.
        let ready = self.streams.iter_mut().zip(&self.tracks);
        let ready = ready.filter(|(stream, _)| stream.cursor.sample < stream.table.samples());
        let Some((stream, track)) = ready.min_by_key(|(stream, _)| stream.cursor.offset) else {
            return Ok(None);
        };
        let most = if stream.is_pcm { PCM_PACKET_SAMPLES } else { 1 };
        let Some(piece) = stream.table.next(&mut stream.cursor, most) else {
            return Ok(None);
        };
        let time = piece.time.saturating_sub(stream.start);
        let at = track.time_base.to_time(time, track.sample_rate);
        let limit = self.input.control().limits.max_packet_bytes;
        let Some(bytes) = usize::try_from(piece.bytes).ok().filter(|&bytes| bytes <= limit) else {
            if stream.table.has_one_size() {
                // All others are as long, and a table may count billions of them.
                stream.cursor.sample = stream.table.samples();
            }
            return Err(Error::damaged("a packet is longer than allowed", piece.offset).at_time(at));
        };
        if piece.offset.saturating_add(piece.bytes) > self.input.size() {
            // Nothing that follows is there either.
            stream.cursor.sample = stream.table.samples();
            let error = Error::truncated("the rest of the sound is missing", self.input.size()).at_time(at);
            return Err(error);
        }
        let first = track.time_base.to_samples(time, track.sample_rate);
        let last = track
            .time_base
            .to_samples(time.saturating_add_unsigned(piece.duration), track.sample_rate);
        let len = stream.packet_samples.map_or(last - first, i64::from);
        // The table leaves the padding out of the last packet.
        let duration = stream.packet_samples.map_or(piece.duration, |samples| {
            let ticks = track.time_base.ticks_of_samples(i64::from(samples), track.sample_rate);
            ticks.unsigned_abs()
        });
        let end = track
            .samples
            .and_then(|samples| i64::try_from(samples).ok())
            .unwrap_or(i64::MAX);
        let unwanted = first.saturating_add(len).saturating_sub(end).clamp(0, len.max(0));
        Ok(Some(Packet {
            track: track.id,
            offset: piece.offset,
            time: Some(time),
            duration: Some(duration),
            trim: Trim {
                start: 0,
                end: u32::try_from(unwanted).unwrap_or(u32::MAX),
            },
            new_track: None,
            data: Cow::Borrowed(self.input.exactly(piece.offset, bytes, "a packet")?),
        }))
    }

    fn seek(&mut self, track: u32, time: i64) -> Result<()> {
        let Some(wanted) = self.streams.get_mut(track as usize) else {
            return Ok(());
        };
        let sample = wanted.table.sample_at(time.saturating_add(wanted.start));
        wanted.cursor = wanted.table.at(sample);
        let Some(unit) = self.tracks.get(track as usize).map(|track| track.time_base) else {
            return Ok(());
        };
        for (stream, other) in self.streams.iter_mut().zip(&self.tracks) {
            if other.id != track {
                let time = unit.in_unit(time, other.time_base);
                stream.cursor = stream
                    .table
                    .at(stream.table.sample_at(time.saturating_add(stream.start)));
            }
        }
        Ok(())
    }

    fn take_problems(&mut self) -> Problems {
        std::mem::take(&mut self.problems)
    }
}
