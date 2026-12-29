//! MP4 (ISO/IEC 14496-12 and 14496-14), M4A and QuickTime, also in fragments.

mod boxes;
mod edits;
mod entry;
mod flow;
mod fragments;
mod languages;
#[cfg(feature = "repair")]
mod listing;
mod movie;
mod packed;
pub(super) mod remains;
mod tables;
#[cfg(feature = "repair")]
pub(crate) mod writer;

use alloc::{borrow::Cow, boxed::Box, vec::Vec};

#[cfg(feature = "repair")]
pub(crate) use self::{
    edits::Edit,
    remains::Remains,
    tables::{Piece, Units},
};
use self::{entry::SoundEntry, flow::Flow, movie::Described, tables::Cursor};
pub(crate) use self::{movie::SoundTrack, packed::in_plain_form, remains::has_ending, tables::SampleTable};
#[cfg(feature = "repair")]
pub(crate) use super::apple::MPEG_1_AUDIO;
use super::{ContainerFormat, Demuxer};
use crate::{
    error::{Error, Result},
    input::Input,
    media::{Codec, Packet, TimeBase, Track, Trim},
    problem::{Problem, Problems},
};

/// Samples of one channel in a packet of PCM.
const PCM_PACKET_SAMPLES: u64 = 4096;

/// Bytes that tell the kind of a packet of Vorbis.
#[cfg(feature = "vorbis")]
const VORBIS_START_BYTES: usize = 2;
/// Bytes that tell how long a packet of Opus is.
#[cfg(feature = "opus")]
const OPUS_START_BYTES: usize = 2;
/// Bytes that tell the length of a packet of ALAC or FLAC.
const LOSSLESS_START_BYTES: usize = 16;

#[derive(Debug)]
struct Stream {
    table: SampleTable,
    cursor: Cursor,
    /// Of the description that the track has.
    form: Form,
    /// Of the other descriptions that chunks may have.
    others: Vec<Other>,
    /// Number of the description of the last packet.
    description: u16,
    /// Time of the first sample that is played, in ticks.
    start: i64,
    /// Length of the sound that is played, in ticks.
    played: i64,
}

/// What a description tells about its packets.
#[derive(Debug)]
struct Form {
    /// Samples of one channel of every packet.
    packet_samples: Option<u32>,
    #[cfg(feature = "vorbis")]
    vorbis: Option<crate::codecs::vorbis::Lengths>,
    is_pcm: bool,
}

#[derive(Debug)]
struct Other {
    track: Track,
    form: Form,
    /// Whether its first packet was looked at, which may tell more than the description.
    #[cfg(any(feature = "aac", feature = "ac3", feature = "mp3"))]
    is_corrected: bool,
}

impl Form {
    fn new(entry: &SoundEntry) -> Self {
        Self {
            packet_samples: entry.packet_samples,
            #[cfg(feature = "vorbis")]
            vorbis: (entry.codec == Codec::Vorbis)
                .then(|| crate::codecs::vorbis::Lengths::new(&entry.codec_config))
                .flatten(),
            is_pcm: matches!(entry.codec, Codec::Pcm(_)),
        }
    }

    /// Follows a correction of the sample rate.
    fn multiply(&mut self, codec: Codec, (old_rate, new_rate): (u32, u32)) {
        if codec == Codec::Aac {
            let factor = new_rate / old_rate.max(1);
            self.packet_samples = self.packet_samples.map(|samples| samples.saturating_mul(factor));
        }
    }
}

#[cfg(any(feature = "aac", feature = "ac3", feature = "mp3"))]
impl Other {
    /// Looks at the first packet, as far as it can be read. `before` is the track with the length that is played, in ticks.
    fn correct(
        &mut self,
        input: &mut Input<'_>,
        table: &SampleTable,
        mut cursor: Cursor,
        (before, played): (&Track, i64),
    ) -> Result<()> {
        let old_rate = self.track.sample_rate;
        let Some(packet) = table.next(&mut cursor, 1) else {
            return Ok(());
        };
        let len = usize::try_from(packet.bytes).unwrap_or(usize::MAX);
        let len = len.min(input.control().limits.max_packet_bytes);
        super::correction::correct_by_frame(&mut self.track, input.up_to(packet.offset, len)?, before);
        let rate = self.track.sample_rate;
        self.form.multiply(self.track.codec, (old_rate, rate));
        self.track.samples = self
            .track
            .samples
            .map(|_| samples_in(played, self.track.time_base, rate));
        Ok(())
    }
}

impl Stream {
    #[cfg(feature = "vorbis")]
    fn forget_lengths(&mut self) {
        let others = self.others.iter_mut().map(|other| &mut other.form);
        let forms = core::iter::once(&mut self.form).chain(others);
        for lengths in forms.filter_map(|form| form.vorbis.as_mut()) {
            lengths.forget();
        }
    }
}

#[derive(Debug)]
pub(crate) struct Mp4Demuxer<'a> {
    input: Input<'a>,
    tracks: Vec<Track>,
    streams: Vec<Stream>,
    problems: Problems,
    /// Set for a stream with fragments.
    flow: Option<Flow>,
    /// Bodies of the boxes with sound.
    #[cfg(feature = "repair")]
    media: Vec<core::ops::Range<u64>>,
}

impl<'a> Mp4Demuxer<'a> {
    pub(crate) fn open(input: Input<'a>, start: u64) -> Result<Self> {
        /// HEIF, AVIF, JPEG 2000 and JPEG XS, which have the boxes of MP4 but no `moov`.
        const PICTURES: [[u8; 4]; 14] = [
            *b"avif", *b"avis", *b"heic", *b"heix", *b"heim", *b"heis", *b"hevc", *b"hevx", *b"mif1", *b"mif2",
            *b"mif3", *b"msf1", *b"j2ki", *b"jpeg",
        ];
        const QUICKTIME: [u8; 4] = *b"qt  ";
        let mut input = in_plain_form(input, start)?;
        let mut problems = Problems::default();
        let is_stream = input.is_endless();
        let (parts, sound_start) = if is_stream {
            flow::boxes_before_sound(&mut input, start)?
        } else {
            let end = input.size();
            let boxes::Top { boxes, broken } = boxes::top(&mut input, start..end)?;
            for place in broken {
                let error = Error::damaged("no box of MP4 where one should be", place);
                problems.push(Problem::of_container(&error));
            }
            (boxes, end)
        };
        let size = input.size();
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
        for error in fragments::read(&mut input, &movie.body, &fragments, &mut sound)? {
            problems.push(Problem::of_container(&error));
        }
        // a program reserves space for the description and writes an empty one first
        if let Some(last) = parts.last().filter(|last| last.missing > 0 && !is_stream)
            && last.kind != *b"moov"
            && sound.iter().all(|track| track.table.samples() == 0)
        {
            let error = Error::truncated("the sound has no samples and the file is cut off", last.start);
            problems.push(Problem::of_container(&error));
        }
        let flow = if is_stream {
            let numbers = sound.iter().map(|track| track.number).collect();
            Flow::new(&mut input, movie, sound_start, numbers)?
        } else {
            None
        };
        if flow.is_some() {
            for track in &mut sound {
                track.table.list_sizes();
            }
        }
        let is_whole = flow.is_none();
        if is_whole {
            for track in &mut sound {
                track.correct_edit(!fragments.is_empty());
                if track.hides_sound {
                    let error = Error::damaged("the list of edits leaves out the sound", movie.start);
                    problems.push(Problem::of_container(&error));
                }
            }
        }
        let sound = (0..).zip(sound);
        let (tracks, streams) = sound.map(|(id, track)| describe(id, track, is_whole)).unzip();
        #[cfg_attr(
            not(any(feature = "aac", feature = "ac3", feature = "mp3")),
            expect(unused_mut, reason = "only the packets of some codecs tell more")
        )]
        let mut demuxer = Self {
            input,
            tracks,
            streams,
            problems,
            flow,
            #[cfg(feature = "repair")]
            media: parts
                .iter()
                .filter(|part| part.kind == *b"mdat")
                .map(|part| part.body.clone())
                .collect(),
        };
        #[cfg(any(feature = "aac", feature = "ac3", feature = "mp3"))]
        super::correction::correct_tracks(&mut demuxer)?;
        Ok(demuxer)
    }
}

#[cfg(feature = "cut")]
impl<'a> Mp4Demuxer<'a> {
    pub(crate) const fn input(&mut self) -> &mut Input<'a> {
        &mut self.input
    }

    /// Number of the description of the last packet of a track, 0 for its own.
    pub(crate) fn last_description(&self, track: u32) -> usize {
        self.streams
            .get(track as usize)
            .map_or(0, |stream| stream.description.into())
    }
}

#[cfg(feature = "repair")]
impl Mp4Demuxer<'_> {
    pub(crate) fn media(&self) -> &[core::ops::Range<u64>] {
        &self.media
    }
}

#[cfg(feature = "repair")]
impl SoundTrack {
    /// As the demuxer describes it.
    pub(crate) fn describe(self) -> Track {
        describe(0, self, true).0
    }
}

/// `is_whole` tells that no more samples will come into the table.
fn describe(id: u32, sound: SoundTrack, is_whole: bool) -> (Track, Stream) {
    let SoundTrack {
        entry,
        others,
        time_base,
        table,
        edit,
        label,
        ..
    } = sound;
    let table_end = if is_whole { table.end() } else { i64::MAX };
    let start = edit.start.min(table_end);
    let end = edit.end.map_or(table_end, |end| end.min(table_end));
    let played = end.saturating_sub(start);
    let is_known = is_whole || edit.end.is_some();
    let coded_bytes = is_whole.then(|| table.bytes());
    let track_of = |entry: SoundEntry| Track {
        id,
        codec: entry.codec,
        sample_rate: entry.sample_rate,
        channels: entry.channels,
        sample_format: entry.sample_format,
        time_base,
        samples: is_known.then(|| samples_in(played, time_base, entry.sample_rate)),
        label: label.clone(),
        coded_bytes,
        codec_config: entry.codec_config,
    };
    let others = others.into_iter().map(|Described { entry, .. }| Other {
        form: Form::new(&entry),
        track: track_of(entry),
        #[cfg(any(feature = "aac", feature = "ac3", feature = "mp3"))]
        is_corrected: false,
    });
    let stream = Stream {
        cursor: table.at(0),
        table,
        form: Form::new(&entry),
        others: others.collect(),
        description: 0,
        start,
        played,
    };
    (track_of(entry), stream)
}

fn samples_in(ticks: i64, unit: TimeBase, sample_rate: u32) -> u64 {
    u64::try_from(unit.to_samples(ticks, sample_rate)).unwrap_or(0)
}

#[cfg(any(feature = "aac", feature = "ac3", feature = "mp3"))]
impl super::correction::SetOutput for Mp4Demuxer<'_> {
    fn set_output(&mut self, index: usize, sample_rate: u32, channels: crate::samples::Channels) {
        let (Some(track), Some(stream)) = (self.tracks.get_mut(index), self.streams.get_mut(index)) else {
            return;
        };
        stream.form.multiply(track.codec, (track.sample_rate, sample_rate));
        (track.sample_rate, track.channels) = (sample_rate, channels);
        let samples = u64::try_from(track.time_base.to_samples(stream.played, sample_rate)).ok();
        // A stream may not tell its length.
        track.samples = track.samples.and(samples);
    }

    #[cfg(feature = "mp3")]
    fn set_layer(&mut self, index: usize, codec: Codec) -> bool {
        self.tracks.get_mut(index).map(|track| track.codec = codec).is_some()
    }

    #[cfg(feature = "mp3")]
    fn set_frames(&mut self, index: usize, frame: crate::codecs::mpeg::header::FrameHeader) {
        let (Some(track), Some(stream)) = (self.tracks.get_mut(index), self.streams.get_mut(index)) else {
            return;
        };
        let first = stream.table.next(&mut stream.table.at(0), 1);
        let ticks = first.map_or(0, |packet| packet.duration);
        let Some(unit) = super::correction::unit_of_frames(track, ticks, frame) else {
            return;
        };
        track.time_base = unit;
        stream.form.packet_samples = stream.form.packet_samples.map(|_| frame.samples());
        self.set_output(index, frame.sample_rate(), frame.channels());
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
        if !self.fill()? {
            return Ok(None);
        }
        // In the order of the file, which is how the tracks are meant to be read.
        let ready = self.streams.iter_mut().zip(&self.tracks);
        let ready = ready.filter(|(stream, _)| stream.cursor.sample < stream.table.samples());
        let Some((stream, track)) = ready.min_by_key(|(stream, _)| stream.cursor.offset) else {
            return Ok(None);
        };
        let description = stream.table.description_at(&stream.cursor);
        let (track, form) = match usize::from(description).checked_sub(1) {
            None => (track, &mut stream.form),
            Some(index) => {
                let Some(other) = stream.others.get_mut(index) else {
                    stream.cursor.sample = stream.table.samples();
                    return Err(Error::unsupported("a description of the sound that came too late"));
                };
                #[cfg(any(feature = "aac", feature = "ac3", feature = "mp3"))]
                if !core::mem::replace(&mut other.is_corrected, true) {
                    other.correct(&mut self.input, &stream.table, stream.cursor, (track, stream.played))?;
                }
                (&other.track, &mut other.form)
            }
        };
        let is_changed = description != stream.description;
        #[cfg(feature = "vorbis")]
        if let Some(lengths) = form.vorbis.as_mut().filter(|_| is_changed) {
            lengths.forget();
        }
        let most = if form.is_pcm { PCM_PACKET_SAMPLES } else { 1 };
        let rests = stream.table.rests_of(stream.cursor.sample).to_vec();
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
        if self.input.is_endless() {
            // Finds the end when it lies in this packet.
            self.input.up_to(piece.offset, bytes)?;
        }
        if piece.offset.saturating_add(piece.bytes) > self.input.size() {
            let size = self.input.size();
            return Err(if stream.table.go_to_next_chunk(&mut stream.cursor, size) {
                Error::damaged("a packet leads behind the end of the file", piece.offset).at_time(at)
            } else {
                // Nothing that follows is there either.
                Error::truncated("the rest of the sound is missing", size).at_time(at)
            });
        }
        let first = track.time_base.to_samples(time, track.sample_rate);
        let last = track
            .time_base
            .to_samples(time.saturating_add_unsigned(piece.duration), track.sample_rate);
        #[cfg(feature = "opus")]
        let packet_samples = if track.codec == Codec::Opus {
            // The last one may be longer than the table tells.
            crate::codecs::opus::duration(self.input.up_to(piece.offset, OPUS_START_BYTES.min(bytes))?)
        } else {
            form.packet_samples
        };
        #[cfg(not(feature = "opus"))]
        let packet_samples = form.packet_samples;
        #[cfg(feature = "vorbis")]
        let packet_samples = match &mut form.vorbis {
            // The table shortens the last one here as well.
            Some(lengths) => lengths.next(self.input.up_to(piece.offset, VORBIS_START_BYTES.min(bytes))?),
            None => packet_samples,
        };
        // The last packet of QuickTime may be shorter than its table tells.
        let packet_samples = if matches!(track.codec, Codec::Alac | Codec::Flac) {
            let start = self.input.up_to(piece.offset, LOSSLESS_START_BYTES.min(bytes))?;
            let told = crate::codecs::told_samples(track.codec, start);
            told.filter(|&told| i64::from(told) < last - first).or(packet_samples)
        } else {
            packet_samples
        };
        let len = packet_samples.map_or(last - first, i64::from);
        // The table leaves the padding out of the last packet.
        let duration = packet_samples.map_or(piece.duration, |samples| {
            let ticks = track.time_base.ticks_of_samples(i64::from(samples), track.sample_rate);
            ticks.unsigned_abs()
        });
        let end = track
            .samples
            .and_then(|samples| i64::try_from(samples).ok())
            .unwrap_or(i64::MAX);
        let unwanted = first.saturating_add(len).saturating_sub(end).clamp(0, len.max(0));
        let data = if rests.is_empty() {
            Cow::Borrowed(self.input.exactly(piece.offset, bytes, "a packet")?)
        } else {
            let mut whole = self.input.exactly(piece.offset, bytes, "a packet")?.to_vec();
            for rest in rests {
                whole.extend_from_slice(self.input.exactly(rest.offset, rest.bytes, "a packet")?);
            }
            Cow::Owned(whole)
        };
        stream.description = description;
        Ok(Some(Packet {
            track: track.id,
            offset: piece.offset,
            time: Some(time),
            duration: Some(duration),
            trim: Trim {
                start: 0,
                end: u32::try_from(unwanted).unwrap_or(u32::MAX),
            },
            new_track: is_changed.then(|| Box::new(track.clone())),
            data,
        }))
    }

    fn seek(&mut self, track: u32, time: i64) -> Result<()> {
        loop {
            let Some(wanted) = self.streams.get(track as usize) else {
                return Ok(());
            };
            if wanted.table.end() > time.saturating_add(wanted.start) || !self.read_fragment()? {
                break;
            }
        }
        let Some(wanted) = self.streams.get_mut(track as usize) else {
            return Ok(());
        };
        let Some(described) = self.tracks.get(track as usize) else {
            return Ok(());
        };
        let unit = described.time_base;
        let sample = wanted.table.sample_at(time.saturating_add(wanted.start));
        let description = wanted.table.description_at(&wanted.table.at(sample));
        let other = usize::from(description).checked_sub(1);
        let other = other.and_then(|index| wanted.others.get(index));
        let codec = other.map_or(described, |other| &other.track).codec;
        // Vorbis only gives sound from the second packet on.
        let first_needed = sample.saturating_sub((codec == Codec::Vorbis).into());
        wanted.cursor = wanted.table.at(first_needed);
        #[cfg(feature = "vorbis")]
        for stream in &mut self.streams {
            stream.forget_lengths();
        }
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
        core::mem::take(&mut self.problems)
    }
}
