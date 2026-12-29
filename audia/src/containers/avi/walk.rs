//! The walk over the chunks of AVI, which finds the streams of sound and where their bytes are.

use alloc::{borrow::ToOwned, vec::Vec};

use super::{CHUNKS, languages, lost::Lost};
use crate::{
    containers::{
        blocks::BlockFormat,
        pieces::{Piece, Pieces},
        riff::{Chunk, ChunkId, UNKNOWN_SIZE, is_plausible_id},
        wav,
    },
    control::Stage,
    error::{Error, Result},
    input::Input,
    media::TrackLabel,
    problem::{Problem, Problems},
};

pub(super) const FILE: ChunkId = *b"RIFF";
pub(super) const LIST: ChunkId = *b"LIST";
/// Lists that are walked through: descriptions, that of a stream, the sound and pictures, and groups of these.
pub(super) const DESCRIPTIONS: ChunkId = *b"hdrl";
pub(super) const STREAM: ChunkId = *b"strl";
pub(super) const MOVIE: ChunkId = *b"movi";
pub(super) const GROUP: ChunkId = *b"rec ";
pub(super) const STREAM_HEADER: ChunkId = *b"strh";
pub(super) const STREAM_FORMAT: ChunkId = *b"strf";
/// The title of a stream, behind its format.
const STREAM_NAME: ChunkId = *b"strn";
pub(super) const INDEX: ChunkId = *b"idx1";
pub(super) const SOUND: ChunkId = *b"auds";
const PICTURES: ChunkId = *b"vids";
/// The kind of a list or of the file, in front of its chunks.
pub(super) const NAME_BYTES: u64 = 4;
/// The number of a stream has two digits.
const MOST_STREAMS: u16 = 100;
/// Longer formats are cut.
const MOST_FORMAT_BYTES: u64 = 1 << 16;
const MOST_TITLE_BYTES: u64 = 1 << 10;
pub(super) const SEARCH_BYTES: usize = 1 << 16;
/// Places that look like a chunk behind damage but are none, before the search gives up.
const MOST_WRONG_PLACES: usize = 1000;

/// What the header of a stream tells about its length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Length {
    /// Units take `scale / rate` seconds.
    scale: u32,
    rate: u32,
    units: u32,
    /// Bytes of a unit, 0 when every chunk is one.
    unit_bytes: u32,
}

fn field(header: &[u8], place: usize) -> Option<u32> {
    header
        .get(place..)?
        .first_chunk()
        .map(|field| u32::from_le_bytes(*field))
}

fn units_of(header: &[u8]) -> Option<u32> {
    const UNITS: usize = 32;
    field(header, UNITS)
}

impl Length {
    /// `None` when the file was not finished, or not by a program that fills in the fields.
    fn parse(header: &[u8]) -> Option<Self> {
        const SCALE: usize = 20;
        const RATE: usize = 24;
        const UNIT_BYTES: usize = 44;
        let length = Self {
            scale: field(header, SCALE)?,
            rate: field(header, RATE)?,
            units: units_of(header)?,
            unit_bytes: field(header, UNIT_BYTES)?,
        };
        (length.scale > 0 && length.rate > 0 && length.units > 0).then_some(length)
    }

    pub(super) fn seconds(self) -> f64 {
        f64::from(self.units) * f64::from(self.scale) / f64::from(self.rate)
    }

    /// The time behind so many chunks, or blocks in them, or bytes.
    pub(super) fn seconds_until(self, chunks: u64, bytes: u64) -> f64 {
        let units = match self.unit_bytes {
            0 => chunks as f64,
            unit_bytes => bytes as f64 / f64::from(unit_bytes),
        };
        units * f64::from(self.scale) / f64::from(self.rate)
    }

    /// 0 when chunks are counted.
    #[cfg(feature = "mpegts")]
    pub(super) fn bytes_per_second(self) -> u32 {
        (f64::from(self.unit_bytes) * f64::from(self.rate) / f64::from(self.scale) + 0.5) as u32
    }

    /// Bytes of the whole stream, for chunks of one unit as many in each as at the start.
    pub(super) fn bytes(self, head: &Found) -> u64 {
        if self.unit_bytes > 0 {
            return u64::from(self.units) * u64::from(self.unit_bytes);
        }
        let chunks = head.pieces.len().max(1);
        (head.size as f64 / chunks as f64 * f64::from(self.units)) as u64
    }
}

#[derive(Default)]
pub(super) struct Found {
    streams: u16,
    /// Whether the stream that is described now is sound.
    is_sound: bool,
    /// The name of its chunks, and what they hold.
    pub(super) sound: Option<(ChunkId, BlockFormat)>,
    pub(super) length: Option<Length>,
    pub(super) label: TrackLabel,
    /// Of the stream that is described now.
    told_length: Option<Length>,
    told_label: TrackLabel,
    /// The other streams of sound, of which only `sound`, `length`, `label`, `pieces` and `size` count.
    pub(super) others: Vec<Self>,
    /// The list with sound and pictures has begun.
    has_movie: bool,
    /// Whether one of the streams of pictures or of sound tells how long it is, `None` when none of them has a place for that.
    counts_pictures: Option<bool>,
    counts_sound: Option<bool>,
    has_pictures: bool,
    /// Only the start of the file was looked at.
    pub(super) is_head: bool,
    pub(super) pieces: Pieces,
    pub(super) size: u64,
    pub(super) problems: Problems,
    pub(super) index: Option<Chunk>,
    /// The last chunk of the stream is not whole.
    pub(super) is_cut: bool,
    /// Indexes of parts of the file, each for one stream.
    pub(super) part_indexes: Vec<Chunk>,
    /// What is missing between the pieces as the index tells it.
    pub(super) lost: Vec<Lost>,
    /// The file is damaged, and `lost` is known to be all that is missing.
    pub(super) is_compared: bool,
}

impl Found {
    /// To try whether the stream can be read.
    #[cfg(feature = "cut")]
    pub(super) fn same_stream(&self) -> Self {
        Self {
            sound: self.sound.clone(),
            pieces: self.pieces.clone(),
            size: self.size,
            lost: self.lost.clone(),
            is_compared: self.is_compared,
            ..Self::default()
        }
    }

    /// As in the names of its chunks.
    #[cfg(feature = "cut")]
    pub(super) fn stream_number(&self) -> Option<u16> {
        let ([tens, ones, ..], _) = self.sound.as_ref()?;
        Some(u16::from(tens.wrapping_sub(b'0')) * 10 + u16::from(ones.wrapping_sub(b'0')))
    }

    fn report(&mut self, error: &Error) {
        self.problems.push(Problem::of_container(error));
    }

    fn add(&mut self, input: &mut Input<'_>, chunk: Chunk) -> Result<()> {
        match chunk.id {
            STREAM_HEADER => {
                const BYTES: u64 = 48;
                /// Behind the kind, the codec, flags and the priority.
                const LANGUAGE: usize = 14;
                let header = input.up_to(chunk.start, chunk.size.min(BYTES) as usize)?;
                self.is_sound = header.starts_with(&SOUND);
                let counts = if header.starts_with(&PICTURES) {
                    Some(&mut self.counts_pictures)
                } else {
                    self.is_sound.then_some(&mut self.counts_sound)
                };
                if let Some((counts, units)) = counts.zip(units_of(header)) {
                    *counts = Some(units > 0 || counts.unwrap_or(false));
                }
                self.told_length = Length::parse(header).filter(|_| self.is_sound);
                let number = header.get(LANGUAGE..).and_then(<[u8]>::first_chunk);
                let language = number.and_then(|number| languages::code_of(u16::from_le_bytes(*number)));
                self.told_label = TrackLabel {
                    language: language.map(ToOwned::to_owned),
                    ..TrackLabel::NONE
                };
            }
            STREAM_FORMAT if self.is_sound => {
                let limits = input.control().limits;
                let bytes = chunk.size.min(MOST_FORMAT_BYTES) as usize;
                let format = input.exactly(chunk.start, bytes, "the format of the sound")?;
                let format = wav::parse_format(format, chunk.start, &limits);
                let name = name_of(self.streams.saturating_sub(1));
                if self.sound.is_none() {
                    self.sound = Some((name, format?));
                    self.length = self.told_length;
                    self.label = core::mem::take(&mut self.told_label);
                } else if let Ok(format) = format
                    // Reading several streams of one source needs a lock, which only the standard library has.
                    && cfg!(feature = "std")
                    && !self.has(name)
                    && self.others.iter().all(|other| !other.has(name))
                {
                    self.others.push(Self {
                        sound: Some((name, format)),
                        length: self.told_length,
                        label: core::mem::take(&mut self.told_label),
                        ..Self::default()
                    });
                }
            }
            STREAM_NAME if self.is_sound => {
                let title = input.up_to(chunk.start, chunk.size.min(MOST_TITLE_BYTES) as usize)?;
                let name = name_of(self.streams.saturating_sub(1));
                if self.has(name) {
                    self.label.set_title(title);
                } else if let Some(other) = self.others.iter_mut().find(|other| other.has(name)) {
                    other.label.set_title(title);
                }
            }
            INDEX if chunk.end() <= input.size() => self.index = self.index.or(Some(chunk)),
            id if is_part_index(id) && chunk.end() <= input.size() => add_part_index(&mut self.part_indexes, chunk),
            id if self.has(id) => self.add_piece(input.size(), chunk),
            [_, _, b'd', b'b' | b'c'] => self.has_pictures = true,
            id => {
                if let Some(other) = self.others.iter_mut().find(|other| other.has(id)) {
                    other.add_piece(input.size(), chunk);
                }
            }
        }
        Ok(())
    }

    fn has(&self, id: ChunkId) -> bool {
        self.sound.as_ref().is_some_and(|(name, _)| *name == id)
    }

    fn add_piece(&mut self, file_size: u64, chunk: Chunk) {
        let bytes = chunk.size.min(file_size.saturating_sub(chunk.start));
        self.is_cut = bytes < chunk.size;
        if bytes > 0 {
            self.pieces.push(Piece {
                in_stream: self.size,
                in_file: chunk.start,
            });
            self.size += bytes;
        }
    }

    /// The size of the chunk at `start` was wrong and reached into what follows, up to `end`.
    fn shorten_last(&mut self, start: u64, end: u64) {
        if let Some(last) = self.pieces.last()
            && last.in_file == start
        {
            self.size = last.in_stream + end.saturating_sub(start);
        }
        for other in &mut self.others {
            other.shorten_last(start, end);
        }
    }
}

pub(super) fn is_part_index(id: ChunkId) -> bool {
    id.starts_with(b"ix")
}

/// Two of them for a gigabyte are usual.
pub(super) fn add_part_index(indexes: &mut Vec<Chunk>, chunk: Chunk) {
    const MOST: usize = 1 << 14;
    if indexes.len() < MOST {
        indexes.push(chunk);
    }
}

pub(super) fn is_of_stream(id: ChunkId) -> bool {
    let [tens, ones, kind @ ..] = id;
    tens.is_ascii_digit() && ones.is_ascii_digit() && matches!(&kind, b"wb" | b"dc" | b"db" | b"pc" | b"tx")
}

/// Whether a chunk is the list with sound and pictures although one of its two names is wrong.
pub(super) fn is_misnamed_movie(input: &mut Input<'_>, chunk: Chunk, name: Option<ChunkId>) -> Result<bool> {
    if (chunk.id == LIST) == (name == Some(MOVIE)) {
        return Ok(false);
    }
    let first = CHUNKS.read(input, chunk.start.saturating_add(NAME_BYTES))?;
    Ok(first.is_some_and(|first| is_of_stream(first.id)))
}

/// Of the chunks with the sound of a stream.
pub(super) fn name_of(stream: u16) -> ChunkId {
    let digit = |value: u16| b'0' + (value % 10) as u8;
    [digit(stream / 10), digit(stream), b'w', b'b']
}

/// The chunk behind `chunk`. Few programs begin every chunk at a multiple of four bytes, and others leave out the byte behind an odd size.
pub(super) fn next_chunk(input: &mut Input<'_>, chunk: Chunk) -> Result<Option<Chunk>> {
    const ALIGNMENT: u64 = 4;
    let next = CHUNKS.next(input, chunk)?;
    let is_right =
        |chunk: &Chunk| is_of_stream(chunk.id) || is_part_index(chunk.id) || matches!(chunk.id, INDEX | LIST);
    if chunk.size % 2 == 1 && !next.as_ref().is_some_and(is_right) {
        let unpadded = CHUNKS.read(input, chunk.end())?;
        if unpadded.as_ref().is_some_and(is_right) {
            return Ok(unpadded);
        }
    }
    let padding = chunk.size.wrapping_neg() % ALIGNMENT;
    if padding < CHUNKS.alignment() || next.is_none_or(|next| is_plausible_id(next.id)) {
        return Ok(next);
    }
    let aligned = CHUNKS.read(input, chunk.end().saturating_add(padding))?;
    Ok(aligned.filter(is_right).or(next))
}

/// The next chunk of the sound that another chunk or the end of the file follows.
fn find_next(input: &mut Input<'_>, mut offset: u64, name: ChunkId) -> Result<Option<Chunk>> {
    let mut wrong_places = 0;
    loop {
        let data = input.up_to(offset, SEARCH_BYTES)?;
        let len = data.len();
        let places: Vec<_> = memchr::memmem::find_iter(data, &name).collect();
        for place in places {
            if let Some(chunk) = CHUNKS.read(input, offset + place as u64)?
                && chunk.end() <= input.size()
                && next_chunk(input, chunk)?.is_none_or(|next| is_plausible_id(next.id))
            {
                return Ok(Some(chunk));
            }
            wrong_places += 1;
            if wrong_places > MOST_WRONG_PLACES {
                return Ok(None);
            }
        }
        if len < SEARCH_BYTES {
            return Ok(None);
        }
        offset += (len - name.len() + 1) as u64;
    }
}

/// Walks over all chunks of the file that begin in front of `end`, also behind damage.
pub(super) fn walk(input: &mut Input<'_>, start: u64, end: u64) -> Result<Found> {
    let mut found = Found::default();
    let size = input.size();
    // Of the part of the file that is read; long ones have several.
    let mut part_end = None;
    let mut has_chunks = false;
    let mut next = CHUNKS.read(input, start)?;
    while let Some(chunk) = next {
        if chunk.start >= end {
            found.is_head = true;
            break;
        }
        input.control().report_in(Stage::Opening, chunk.start, size);
        // `GStreamer` begins with the sizes of a file that holds nothing, and corrects them at the end.
        let is_first = found.has_movie && !has_chunks && is_of_stream(chunk.id);
        has_chunks |= is_first;
        if is_first && part_end.is_some_and(|end| chunk.start > end) {
            part_end = None;
        }
        if chunk.id != FILE && part_end.is_some_and(|end| chunk.start > end) {
            // Something else behind the file, such as a tag.
            break;
        }
        let inside = chunk.start.saturating_add(NAME_BYTES);
        if chunk.id == FILE {
            // Recordings that were not finished have no size.
            part_end = (chunk.size > NAME_BYTES && chunk.size != UNKNOWN_SIZE).then(|| chunk.end());
            // Some programs count the header as well.
            if part_end.is_some_and(|end| end > size + CHUNKS.header_bytes() as u64) {
                found.report(&Error::truncated("the file is shorter than it says", size));
            }
            next = CHUNKS.read(input, inside)?;
            continue;
        }
        if chunk.id == LIST || !found.has_movie {
            let name = input.up_to(chunk.start, NAME_BYTES as usize)?.first_chunk().copied();
            let is_list = chunk.id == LIST;
            if is_list && name == Some(STREAM) {
                found.streams = found.streams.saturating_add(1);
                found.is_sound = false;
                if found.streams > MOST_STREAMS {
                    return Err(Error::limit("the number of streams", MOST_STREAMS));
                }
            }
            let is_known = is_list && matches!(name, Some(DESCRIPTIONS | STREAM | MOVIE | GROUP));
            let is_misnamed = !is_known && !found.has_movie && is_misnamed_movie(input, chunk, name)?;
            if is_misnamed {
                let what = "the list with the sound of AVI has a wrong name";
                found.report(&Error::damaged(what, chunk.start));
            }
            if is_known || is_misnamed {
                found.has_movie |= is_misnamed || name == Some(MOVIE);
                next = CHUNKS.read(input, inside)?;
                continue;
            }
        }
        if is_plausible_id(chunk.id) {
            found.add(input, chunk)?;
            if chunk.end() <= size {
                next = next_chunk(input, chunk)?;
                continue;
            }
        }
        let name = found.sound.as_ref().map(|(name, _)| *name);
        next = match name {
            Some(name) => find_next(input, chunk.start, name)?,
            None => None,
        };
        if next.is_some() || !is_plausible_id(chunk.id) {
            found.report(&Error::damaged("no chunk of AVI where one should be", chunk.start));
        } else if found.problems.is_empty() {
            found.report(&Error::truncated("the file ends in a chunk", size));
        }
        if let Some(next) = next {
            found.shorten_last(chunk.start, next.start - CHUNKS.header_bytes() as u64);
        }
    }
    let is_counted = found
        .counts_pictures
        .filter(|_| found.has_pictures)
        .or(found.counts_sound)
        .unwrap_or(true);
    if !is_counted && !found.is_head && found.pieces.len() > 1 {
        found.problems.push(Problem::unfinished());
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use alloc::boxed::Box;

    use super::*;
    use crate::control::Control;
    #[cfg(feature = "aac")]
    use crate::{containers::avi::open_packets, media::Codec};

    fn chunk(id: [u8; 4], body: &[u8]) -> Vec<u8> {
        let size = (body.len() as u32).to_le_bytes();
        let padding = &[0][..body.len() % 2];
        [&id[..], &size[..], body, padding].concat()
    }

    fn file(movie: &[u8]) -> Vec<u8> {
        let format = b"\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0";
        let of_pictures = [&b"strl"[..], &chunk(*b"strh", b"vids"), &chunk(*b"strf", &[0; 40])].concat();
        let of_sound = [&b"strl"[..], &chunk(*b"strh", b"auds"), &chunk(*b"strf", format)].concat();
        let descriptions = [
            &b"hdrl"[..],
            &chunk(*b"LIST", &of_pictures),
            &chunk(*b"LIST", &of_sound),
        ]
        .concat();
        let movie = [b"movi", movie].concat();
        let body = [&b"AVI "[..], &chunk(*b"LIST", &descriptions), &chunk(*b"LIST", &movie)].concat();
        chunk(*b"RIFF", &body)
    }

    fn walked(data: &[u8]) -> Found {
        walk(&mut Input::new(Box::new(data), Control::default()), 0, u64::MAX).unwrap()
    }

    #[test]
    fn sound_is_found_between_pictures() {
        let movie = [
            chunk(*b"01wb", b"abcd"),
            chunk(*b"00dc", b"xyz"),
            chunk(*b"01wb", b"efgh"),
        ]
        .concat();
        let data = file(&movie);
        let found = walked(&data);
        assert!(found.problems.is_empty(), "{:?}", found.problems);
        assert_eq!((found.size, found.pieces.len()), (8, 2));
        assert_eq!(found.sound.as_ref().unwrap().0, *b"01wb");
        let with_tag = [&data[..], b"TAG and more than eight bytes"].concat();
        assert!(walked(&with_tag).problems.is_empty());
        let cut = walked(&data[..data.len() - 2]);
        assert_eq!((cut.size, cut.problems.count()), (6, 1));
    }

    #[test]
    fn chunks_may_begin_at_every_fourth_byte() {
        let aligned = |id, body: &[u8]| {
            let mut data = chunk(id, body);
            data.resize(data.len().next_multiple_of(4), 0);
            data
        };
        let movie = [
            aligned(*b"00dc", b"x"),
            aligned(*b"01wb", b"abcde"),
            aligned(*b"00dc", b"xyzab"),
            aligned(*b"01wb", b"efgh"),
        ]
        .concat();
        let mut data = file(&movie);
        // With the header of the file, as the same program counts.
        let size = (data.len() as u32).to_le_bytes();
        data[4..8].copy_from_slice(&size);
        let found = walked(&data);
        assert!(found.problems.is_empty(), "{:?}", found.problems);
        assert_eq!((found.size, found.pieces.len()), (9, 2));
    }

    #[test]
    fn the_byte_behind_an_odd_size_may_be_missing() {
        let bare = |id, body: &[u8]| {
            let mut data = chunk(id, body);
            data.truncate(CHUNKS.header_bytes() + body.len());
            data
        };
        let movie = [
            bare(*b"00dc", b"x"),
            bare(*b"01wb", b"abcde"),
            bare(*b"00dc", b"xyzab"),
            bare(*b"01wb", b"efgh"),
            bare(*b"00dc", b"xyz"),
        ]
        .concat();
        let found = walked(&file(&movie));
        assert!(found.problems.is_empty(), "{:?}", found.problems);
        assert_eq!((found.size, found.pieces.len()), (9, 2));
    }

    #[test]
    fn a_stream_has_a_language_and_a_title() {
        let format = b"\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0";
        let stream = |kind: &[u8], title: &[u8]| {
            let header = chunk(*b"strh", kind);
            let body = [&b"strl"[..], &header, &chunk(*b"strf", format), &chunk(*b"strn", title)].concat();
            chunk(*b"LIST", &body)
        };
        let streams = [
            stream(b"vids", b"Film\0"),
            // Polish as it is spoken in Poland.
            stream(b"auds\0\0\0\0\0\0\0\0\0\0\x15\x04", b"Lektor\0"),
            stream(b"auds", b"\0"),
        ]
        .concat();
        let found = walked(&chunk(*b"RIFF", &[b"AVI ", &streams[..]].concat()));
        assert_eq!(found.label.title.as_deref(), Some("Lektor"));
        assert_eq!(found.label.language.as_deref(), Some("pol"));
        assert!(found.others.iter().all(|other| other.label == TrackLabel::NONE));
    }

    #[test]
    fn the_header_of_a_stream_tells_its_length() {
        let header = |fields: [u32; 4]| {
            let [scale, rate, units, unit_bytes] = fields.map(u32::to_le_bytes);
            [
                &b"auds"[..],
                &[0; 16],
                &scale,
                &rate,
                &[0; 4],
                &units,
                &[0; 8],
                &unit_bytes,
            ]
            .concat()
        };
        let head = Found {
            size: 300,
            pieces: [0, 200]
                .into_iter()
                .map(|in_stream| Piece { in_stream, in_file: 0 })
                .collect::<Vec<_>>()
                .into(),
            ..Found::default()
        };
        let samples = Length::parse(&header([1, 8000, 20_000, 2])).unwrap();
        assert_eq!((samples.seconds(), samples.bytes(&head)), (2.5, 40_000));
        let packets = Length::parse(&header([512, 1024, 40, 0])).unwrap();
        assert_eq!((packets.seconds(), packets.bytes(&head)), (20.0, 6000));
        assert_eq!(Length::parse(&header([1, 8000, 0, 2])), None);
        assert_eq!(Length::parse(&header([0, 8000, 1, 2])), None);
        assert_eq!(Length::parse(b"auds"), None);
    }

    #[cfg(feature = "aac")]
    #[test]
    fn every_chunk_is_a_packet_of_aac() {
        let movie = [chunk(*b"01wb", b"abcde"), chunk(*b"01wb", b"fgh")].concat();
        let data = file(&movie);
        let format = |config: &[u8]| BlockFormat {
            codec: Codec::Other(crate::media::CodecId::Wave(wav::TAG_AAC)),
            sample_rate: 8000,
            channels: crate::samples::Channels::new(1),
            block_bytes: 1,
            codec_config: config.to_vec(),
        };
        let found = walked(&data);
        let opened = |config: &'static [u8]| {
            let input = Input::new(Box::new(&data[..]), Control::default());
            open_packets(input, &found, format(config), Problems::default())
        };
        assert!(opened(&[]).is_err());
        let mut demuxer = opened(&[0x12, 0x10]).unwrap();
        assert_eq!(demuxer.tracks()[0].sample_rate, 44_100);
        assert_eq!(&*demuxer.next_packet().unwrap().unwrap().data, b"abcde");
        let second = demuxer.next_packet().unwrap().unwrap();
        assert_eq!((&*second.data, second.time), (&b"fgh"[..], Some(1024)));
        assert!(demuxer.next_packet().unwrap().is_none());
    }

    #[test]
    fn the_way_is_found_behind_a_wrong_size() {
        let mut movie = [
            chunk(*b"01wb", b"abcd"),
            chunk(*b"00dc", b"xyz"),
            chunk(*b"01wb", b"efgh"),
        ]
        .concat();
        movie[4..8].copy_from_slice(&5000_u32.to_le_bytes());
        let found = walked(&file(&movie));
        assert_eq!((found.problems.count(), found.pieces.len()), (1, 2));
        movie[4..8].copy_from_slice(&4_u32.to_le_bytes());
        movie[12..16].fill(0xff);
        let found = walked(&file(&movie));
        assert_eq!((found.problems.count(), found.size), (1, 8));
    }
}
