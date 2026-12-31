//! Writing an AVI file again: chunks and stream headers are copied, counts and index are new.

use std::borrow::Cow;

use super::{
    AVIH, AviDemuxer, FLAGS_AT, HAS_INDEX, HDRL, IDX1, INDX, MOVI, STRF, STRH, STRL,
    chunk::{FourCc, LIST, RIFF},
    lost::silence,
    open_dml::{IndexEntry, Place, index_of_indexes, index_of_list},
    stream::{BLOCK_AT, LENGTH_AT, RATE_AT, SAMPLE_SIZE_AT, SCALE_AT, START_AT, Stream},
};
use crate::{
    containers::{
        output::Output,
        rewrite::{BoxedWriter, Changes, Details, Grain, NewPacket, Rewrite, Writer},
    },
    error::Result,
    media::TrackKind,
};

/// Letters that tell the kind of a chunk.
const KIND: usize = 2;
const AVI: FourCc = *b"AVI ";
const AVIX: FourCc = *b"AVIX";
/// The list with the number of pictures in all lists.
const ODML: FourCc = *b"odml";
const DMLH: FourCc = *b"dmlh";
const FLAG_KEY: u32 = 0x10;
const LIST_HEADER: usize = 12;
const CHUNK_HEADER: usize = 8;
/// Bytes of the name of a list, which offsets count from.
const NAME: u32 = 4;
/// Of an entry in the old index.
const OLD_ENTRY: usize = 16;
/// `OpenDML` asks for a new RIFF list after a gigabyte.
const MAX_LIST: u64 = 1 << 30;
const FRAMES_AT: usize = 16;
const STREAMS_AT: usize = 24;
const MAIN_HEADER: usize = 56;
const MICROSECONDS: f64 = 1e6;

pub(super) fn write_chunk(out: &mut Vec<u8>, id: FourCc, payload: &[u8]) {
    out.extend_from_slice(&id);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    if !payload.len().is_multiple_of(2) {
        out.push(0);
    }
}

fn write_list_header(out: &mut Vec<u8>, id: FourCc, kind: FourCc, size: u64) {
    out.extend_from_slice(&id);
    out.extend_from_slice(&u32::try_from(size + 4).unwrap_or(u32::MAX).to_le_bytes());
    out.extend_from_slice(&kind);
}

fn write_list(out: &mut Vec<u8>, kind: FourCc, payload: &[u8]) {
    write_list_header(out, LIST, kind, payload.len() as u64);
    out.extend_from_slice(payload);
}

pub(super) fn set(payload: &mut [u8], at: usize, value: u32) {
    if let Some(field) = payload.get_mut(at..at + 4) {
        field.copy_from_slice(&value.to_le_bytes());
    }
}

/// Tells how fast sound is played whose program had not written it yet.
fn set_speed(stream: &Stream, new: &NewStream, id: FourCc, payload: &mut [u8]) {
    const BYTES_PER_SECOND_AT: usize = 8;
    let base = stream.track.time_base;
    if id == STRH {
        set(payload, SCALE_AT, base.numerator);
        set(payload, RATE_AT, base.denominator);
        set(payload, SAMPLE_SIZE_AT, 0);
    } else if id == STRF {
        let seconds = base.seconds(new.ticks);
        if seconds > 0.0 {
            set(payload, BYTES_PER_SECOND_AT, (new.bytes as f64 / seconds) as u32);
        }
        if let Some(block) = payload.get_mut(BLOCK_AT..BLOCK_AT + 2) {
            block.copy_from_slice(&(base.numerator as u16).to_le_bytes());
        }
    }
}

impl AviDemuxer<'_> {
    fn is_left_out(&self, track: u32) -> bool {
        self.streams
            .get(track as usize)
            .is_some_and(|stream| stream.is_left_out)
    }

    fn main_header(&self, frames: u32, streams: &[NewStream]) -> Vec<u8> {
        let stored = self
            .header
            .child(&self.head, AVIH)
            .map(|main| main.payload(&self.head).to_vec());
        let mut main = stored.filter(|main| main.len() >= MAIN_HEADER).unwrap_or_else(|| {
            const SIZE_AT: usize = 32;
            let mut main = vec![0; MAIN_HEADER];
            let mut tracks = self.info.tracks.iter();
            if let Some((track, video)) = tracks.find_map(|track| Some((track, track.video()?))) {
                set(&mut main, 0, (track.time_base.seconds(1) * MICROSECONDS) as u32);
                set(&mut main, SIZE_AT, video.width);
                set(&mut main, SIZE_AT + 4, video.height);
            }
            main
        });
        let flags = main.get(FLAGS_AT..).and_then(|rest| rest.first_chunk()).copied();
        set(&mut main, FLAGS_AT, flags.map_or(0, u32::from_le_bytes) | HAS_INDEX);
        set(&mut main, FRAMES_AT, frames);
        let count = streams.iter().filter(|stream| stream.number.is_some()).count();
        set(&mut main, STREAMS_AT, count as u32);
        main
    }

    /// With several lists the header has an index of the indexes in them for every stream.
    fn write_header(&self, out: &mut Vec<u8>, streams: &[NewStream], indexes: Option<&Indexes>) {
        let videos = self.streams.iter().zip(streams);
        let frames = videos
            .filter(|(stream, _)| stream.track.video().is_some())
            .map(|(_, new)| new.ticks as u32)
            .max()
            .unwrap_or(0);
        // the oldest number is that of the first list
        let first_frames = indexes.map_or(frames, |indexes| indexes.first_frames);
        let mut header = Vec::new();
        write_chunk(&mut header, AVIH, &self.main_header(first_frames, streams));
        let lists = self
            .header
            .children(&self.head)
            .filter(|chunk| chunk.list == Some(STRL));
        let lists = lists.zip(&self.streams).zip(streams);
        for ((list, old), new) in lists.filter(|(_, new)| new.number.is_some()) {
            let mut stream = Vec::new();
            for child in list.children(&self.head).filter(|child| child.id != INDX) {
                let mut payload = child.payload(&self.head).to_vec();
                if child.id == STRH {
                    set(&mut payload, START_AT, new.start as u32);
                    set(&mut payload, LENGTH_AT, new.ticks as u32);
                }
                if old.lacks_rate {
                    set_speed(old, new, child.id, &mut payload);
                }
                write_chunk(&mut stream, child.id, &payload);
            }
            let of_stream = indexes.zip(new.number).and_then(|(indexes, number)| {
                let (id, places) = indexes.streams.get(usize::from(number))?;
                Some(index_of_indexes(*id, places))
            });
            if let Some(index) = of_stream {
                write_chunk(&mut stream, INDX, &index);
            }
            write_list(&mut header, STRL, &stream);
        }
        if indexes.is_some() {
            let mut all = Vec::new();
            write_chunk(&mut all, DMLH, &frames.to_le_bytes());
            write_list(&mut header, ODML, &all);
        }
        write_list(out, HDRL, &header);
    }

    fn write_index(out: &mut Vec<u8>, entries: &[IndexEntry]) {
        let mut index = Vec::with_capacity(entries.len() * OLD_ENTRY);
        for entry in entries {
            index.extend_from_slice(&entry.id);
            let flags = if entry.key { FLAG_KEY } else { 0 };
            for value in [flags, entry.offset, entry.size] {
                index.extend_from_slice(&value.to_le_bytes());
            }
        }
        write_chunk(out, IDX1, &index);
    }
}

struct NewStream {
    /// `None` for one that is left out.
    number: Option<u8>,
    /// Ticks in the file so far.
    ticks: i64,
    bytes: u64,
    /// Ticks before the first packet, for sound that begins late.
    start: i64,
    /// When its last packet is over.
    end: Option<i64>,
}

/// The indexes in the lists of a file with several of them.
struct Indexes {
    first_frames: u32,
    /// For every new stream the name of its chunks and an index in each list that has some.
    streams: Vec<(FourCc, Vec<Place>)>,
}

/// A `movi` list and what lies in it.
struct Part<'a> {
    list: Output<'a>,
    index: Vec<IndexEntry>,
}

impl<'a> Part<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            list: Output::new(data),
            index: Vec::new(),
        }
    }
}

struct AviWriter<'a> {
    source: AviDemuxer<'a>,
    streams: Vec<NewStream>,
    parts: Vec<Part<'a>>,
    most_list_bytes: u64,
    /// Everything is where it was in the old file, but for what cannot be read.
    keeps_times: bool,
}

impl<'a> AviWriter<'a> {
    fn add_chunk(&mut self, id: FourCc, key: bool, data: Cow<'a, [u8]>) {
        let size = data.len();
        let is_full = |part: &Part<'_>| part.list.len() + size as u64 > self.most_list_bytes;
        if self.parts.last().is_none_or(is_full) {
            self.parts.push(Part::new(self.source.data));
        }
        let Some(Part { list, index }) = self.parts.last_mut() else {
            return;
        };
        index.push(IndexEntry {
            id,
            key,
            offset: list.len() as u32 + NAME,
            size: size as u32,
        });
        list.push(&id);
        list.push(&(size as u32).to_le_bytes());
        list.add(data);
        if !size.is_multiple_of(2) {
            list.push(&[0]);
        }
    }

    /// Ticks of a stream in a part.
    fn ticks_of(&self, number: u8, part: &Part<'_>) -> u32 {
        let mut streams = self.source.streams.iter().zip(&self.streams);
        let sample_size = streams
            .find(|(_, new)| new.number == Some(number))
            .map_or(0, |(stream, _)| stream.sample_size);
        let own = part.index.iter().filter(|entry| entry.is_of(number));
        own.map(|entry| entry.size.checked_div(sample_size).unwrap_or(1)).sum()
    }

    /// Puts an index of every stream at the end of each list. The header, which stands in front of all of them, tells where
    /// they are.
    fn add_indexes(&mut self) -> Indexes {
        let numbers: Vec<u8> = self.streams.iter().filter_map(|stream| stream.number).collect();
        let video = self.source.streams.iter().zip(&self.streams).find_map(|(stream, new)| {
            stream.track.video()?;
            new.number
        });
        let id_of = |number: u8| {
            let mut entries = self.parts.iter().flat_map(|part| &part.index);
            entries
                .find(|entry| entry.is_of(number))
                .map_or([0; 4], |entry| entry.id)
        };
        let mut indexes = Indexes {
            first_frames: match (video, self.parts.first()) {
                (Some(video), Some(first)) => self.ticks_of(video, first),
                _ => 0,
            },
            streams: numbers
                .iter()
                .map(|&number| {
                    let places = self.parts.iter().filter_map(|part| {
                        part.index.iter().find(|entry| entry.is_of(number))?;
                        Some(Place {
                            offset: 0,
                            size: 0,
                            ticks: self.ticks_of(number, part),
                        })
                    });
                    (id_of(number), places.collect())
                })
                .collect(),
        };
        let mut header = Vec::new();
        self.source.write_header(&mut header, &self.streams, Some(&indexes));
        let mut position = header.len() as u64;
        let mut filled = vec![0; numbers.len()];
        for (at, part) in self.parts.iter_mut().enumerate() {
            position += 2 * LIST_HEADER as u64;
            let name = position - u64::from(NAME);
            for ((&number, (_, places)), filled) in numbers.iter().zip(&mut indexes.streams).zip(&mut filled) {
                let Some(index) = index_of_list(&part.index, number, name) else {
                    continue;
                };
                if let Some(place) = places.get_mut(*filled) {
                    place.offset = position + part.list.len();
                    place.size = index.len() as u32;
                }
                *filled += 1;
                part.list.push(&index);
            }
            position += part.list.len();
            if at == 0 {
                position += (CHUNK_HEADER + part.index.len() * OLD_ENTRY) as u64;
            }
        }
        indexes
    }
}

impl<'a> Writer<'a> for AviWriter<'a> {
    /// AVI has no time stamps, so a picture that is missing becomes an empty chunk, which repeats the one before it, and
    /// sound that damage took away becomes silence.
    fn add(&mut self, mut packet: NewPacket<'a>) -> Result<()> {
        /// A gap between pictures that is longer than this comes from a damaged count.
        const LONGEST_GAP: i64 = 1 << 20;
        let at = packet.track as usize;
        let (Some(stream), Some(new)) = (self.source.streams.get(at), self.streams.get_mut(at)) else {
            return Ok(());
        };
        let Some(number) = new.number else { return Ok(()) };
        let is_video = matches!(stream.track.kind, TrackKind::Video(_));
        let time = packet.dts.unwrap_or(new.ticks);
        let extras = std::mem::take(&mut packet.details.extras);
        let has_lost = extras
            .get(KIND..)
            .is_some_and(|lost| lost.iter().any(|&byte| byte != 0));
        if stream.is_plain_sound {
            packet.trim(Grain {
                ticks: 1,
                bytes: stream.sample_size as usize,
            });
        }
        let (mut missing, mut silent) = (0, Vec::new());
        if is_video {
            missing = (time - new.ticks).clamp(0, LONGEST_GAP);
        } else if new.ticks == 0 {
            new.start = time.max(0);
        } else if let Some(end) = new.end.filter(|_| self.keeps_times || has_lost && !packet.is_spliced) {
            silent = silence(stream, time - end, &packet.data);
        }
        new.end = packet.details.end;
        let ticks_of = |data: &[u8]| match stream.sample_size {
            0 => 1,
            sample => data.len() as i64 / i64::from(sample),
        };
        new.ticks += missing + ticks_of(&packet.data) + silent.iter().map(|chunk| ticks_of(chunk)).sum::<i64>();
        new.bytes += packet.data.len() as u64;
        let [kind, format] = extras
            .first_chunk()
            .copied()
            .unwrap_or(if is_video { *b"dc" } else { *b"wb" });
        let id = [b'0' + number / 10, b'0' + number % 10, kind, format];
        for _ in 0..missing {
            self.add_chunk(id, false, Cow::Borrowed(&[]));
        }
        for chunk in silent {
            self.add_chunk(id, true, Cow::Owned(chunk));
        }
        self.add_chunk(id, packet.key, packet.data);
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> Result<Output<'a>> {
        let indexes = (self.parts.len() > 1).then(|| self.add_indexes());
        let mut output = Output::new(self.source.data);
        for (number, Part { list, index }) in self.parts.into_iter().enumerate() {
            let mut before = Vec::new();
            let mut after = Vec::new();
            if number == 0 {
                self.source.write_header(&mut before, &self.streams, indexes.as_ref());
                AviDemuxer::write_index(&mut after, &index);
            }
            let size = (before.len() + LIST_HEADER + after.len()) as u64 + list.len();
            let mut head = Vec::new();
            write_list_header(&mut head, RIFF, if number == 0 { AVI } else { AVIX }, size);
            head.extend(before);
            write_list_header(&mut head, LIST, MOVI, list.len());
            output.push(&head);
            output.append(list);
            output.push(&after);
        }
        Ok(output)
    }
}

impl<'a> Rewrite<'a> for AviDemuxer<'a> {
    #[cfg(feature = "edit")]
    fn begin_at(&mut self, begin: crate::containers::rewrite::Begin) -> Result<bool> {
        crate::containers::Demuxer::seek(self, begin.track, begin.pts)?;
        self.selected = None;
        Ok(true)
    }

    fn writer(&self, changes: &Changes) -> Result<BoxedWriter<'a>> {
        let mut numbers = 0..;
        let streams = (0..self.streams.len() as u32).map(|track| NewStream {
            number: (changes.keeps(track) && !self.is_left_out(track))
                .then(|| numbers.next())
                .flatten(),
            ticks: 0,
            bytes: 0,
            start: 0,
            end: None,
        });
        Ok(Box::new(AviWriter {
            streams: streams.collect(),
            source: self.clone(),
            parts: vec![Part::new(self.data)],
            most_list_bytes: MAX_LIST,
            keeps_times: changes.parts.is_empty(),
        }))
    }

    #[cfg(feature = "edit")]
    fn abilities(&self, track: u32) -> crate::containers::rewrite::Abilities {
        use crate::containers::rewrite::Abilities;

        let stream = self.streams.get(track as usize);
        Abilities {
            cuts_sound: stream.is_some_and(|stream| stream.is_plain_sound),
            ..Abilities::default()
        }
    }

    #[cfg(feature = "convert")]
    fn stream_format(&self, track: u32) -> Option<Vec<u8>> {
        Some(self.streams.get(track as usize)?.format.clone())
    }

    #[cfg(feature = "convert")]
    fn label(&self, track: u32) -> crate::containers::convert::Label {
        self.label_of(track)
    }

    #[cfg(feature = "convert")]
    fn story(&self) -> crate::containers::convert::Story {
        self.own_story()
    }

    /// The two letters that tell the kind of a chunk, and the ticks that damage took away in front of it.
    fn last_details(&self) -> Details {
        let mut extras = self.last_kind.to_vec();
        extras.extend_from_slice(&self.last_lost.to_le_bytes());
        Details {
            end: self.last_end,
            extras,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        containers::Demuxer,
        limits::{Cancel, Limits},
    };

    fn open(data: &[u8]) -> AviDemuxer<'_> {
        AviDemuxer::new(data, Limits::default(), &Cancel::default()).unwrap()
    }

    fn packets(data: &[u8]) -> Vec<(u32, Option<i64>, bool, Vec<u8>)> {
        let mut demuxer = open(data);
        std::iter::from_fn(|| demuxer.next_packet().unwrap())
            .map(|packet| (packet.track, packet.pts, packet.key, packet.data.into_owned()))
            .collect()
    }

    #[test]
    fn long_files_have_an_index_in_every_list() {
        const MOST_BYTES: u64 = 10_000;
        let data = include_bytes!("../../../tests/corpus/avi/audio_mp3.avi");
        let mut source = open(data);
        let mut numbers = 0..;
        let mut writer = Box::new(AviWriter {
            streams: source
                .streams
                .iter()
                .map(|_| NewStream {
                    number: numbers.next(),
                    ticks: 0,
                    bytes: 0,
                    start: 0,
                    end: None,
                })
                .collect(),
            source: source.clone(),
            parts: vec![Part::new(data)],
            most_list_bytes: MOST_BYTES,
            keeps_times: true,
        });
        while let Some(packet) = source.next_packet().unwrap() {
            let details = source.last_details();
            let packet = NewPacket {
                track: packet.track,
                key: packet.key,
                pts: packet.pts,
                dts: packet.dts,
                config: None,
                data: packet.data,
                details,
                unwanted: (0, 0),
                is_spliced: false,
            };
            writer.add(packet).unwrap();
        }
        assert!(writer.parts.len() > 2);
        let file = writer.finish().unwrap().to_bytes().into_owned();
        assert_eq!(packets(&file), packets(data));

        // the indexes alone, without the old one of the first list
        let mut without = file.clone();
        let old = without.windows(4).position(|name| name == b"idx1").unwrap();
        without[old..old + 4].copy_from_slice(b"JUNK");
        let (whole, new) = (open(&file), open(&without));
        assert!(!new.index.entries().is_empty());
        assert_eq!(new.index.entries(), whole.index.entries());
    }
}
