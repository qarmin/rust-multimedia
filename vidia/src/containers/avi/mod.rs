//! AVI with the `OpenDML` extensions. Packets come from walking the `movi` lists, the indexes only name key frames.

#[cfg(feature = "convert")]
mod account;
mod agreement;
mod chunk;
mod head;
mod index;
mod lost;
#[cfg(feature = "rewrite")]
mod open_dml;
#[cfg(feature = "repair")]
mod recovery;
mod stream;
#[cfg(all(
    feature = "repair",
    feature = "mp4",
    feature = "sound",
    any(feature = "h264", feature = "hevc")
))]
mod undescribed;
#[cfg(feature = "rewrite")]
mod writer;

use std::borrow::Cow;

use chunk::{Chunk, FourCc, IDX1, JUNK, LIST, RIFF};
use index::{ChunkIndex, IndexReader, is_packet, stream_of};
use stream::{Stream, parse_stream};
#[cfg(all(
    feature = "repair",
    feature = "mp4",
    feature = "sound",
    any(feature = "h264", feature = "hevc")
))]
pub(crate) use undescribed::StreamKind;

use super::{Demuxer, StatedLength};
use crate::{
    error::{Error, Result},
    limits::{Cancel, Limits},
    media::{MediaInfo, Packet, TrackKind},
    search::{first_place, occurrences},
};

const MAX_STREAMS: usize = 100;
const HDRL: FourCc = *b"hdrl";
const STRL: FourCc = *b"strl";
const MOVI: FourCc = *b"movi";
const REC: FourCc = *b"rec ";
const AVIH: FourCc = *b"avih";
const STRH: FourCc = *b"strh";
const STRF: FourCc = *b"strf";
const INDX: FourCc = *b"indx";
const HAS_INDEX: u32 = 0x10;
const FLAGS_AT: usize = 12;

/// `00dc` and `01wb`, but `00__` where frames of DV have their sound inside.
const fn is_chunk_with_data(id: FourCc) -> bool {
    matches!(id, [b'0'..=b'9', b'0'..=b'9', kind, _] if kind.is_ascii_alphabetic() || kind == b'_')
}

/// Names a chunk of a `movi` list may have besides those of streams.
const fn is_auxiliary(id: FourCc) -> bool {
    matches!(
        id,
        JUNK | IDX1 | LIST | RIFF | [b'i', b'x', _, _] | [b'J' | b'j', b'u' | b'U', _, _]
    )
}

#[derive(Debug, Clone, Default)]
struct Cursor {
    position: usize,
    /// Next tick of every stream.
    ticks: Vec<i64>,
    /// Ticks of every stream that only the index still knows, since its last packet.
    lost: Vec<i64>,
    /// Where the chunk of a stream read last begins, and its size.
    last_chunk: Option<(usize, usize)>,
    /// The chunk whose damaged header was reported.
    reported: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct AviDemuxer<'a> {
    data: &'a [u8],
    /// What `header` lies in: the data, everything up to the pictures with corrected fields, or a new description of files that
    /// lost theirs.
    head: Cow<'a, [u8]>,
    limits: Limits,
    cancel: Cancel,
    info: MediaInfo,
    streams: Vec<Stream>,
    index: ChunkIndex,
    /// The index behind the first list of data.
    index_chunk: Option<Chunk>,
    is_index_compared: bool,
    first_movi: usize,
    header: Chunk,
    errors: Vec<Error>,
    cursor: Cursor,
    selected: Option<usize>,
    /// The letters in the name of the chunk read last.
    #[cfg(feature = "rewrite")]
    last_kind: [u8; 2],
    #[cfg(feature = "rewrite")]
    last_end: Option<i64>,
    /// Ticks that damage took away in front of it.
    #[cfg(feature = "rewrite")]
    last_lost: i64,
}

impl<'a> AviDemuxer<'a> {
    pub fn new(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Result<Self> {
        let riff = Chunk::read(data, 0)?;
        let mut demuxer = Self::empty(data, limits, cancel);
        if riff.end > data.len() {
            demuxer.errors.push(Error::Truncated {
                what: "RIFF list",
                offset: data.len() as u64,
            });
        }
        let missing = |what| Error::Malformed {
            what,
            offset: riff.start as u64,
        };
        let movi = demuxer.find_movi(&riff);
        if let Some(mended) = movi.and_then(|movi| head::mend(data, movi.offset)) {
            let damage = mended.damage.iter().map(|&(what, offset)| Error::Malformed {
                what,
                offset: offset as u64,
            });
            demuxer.errors.extend(damage);
            demuxer.head = Cow::Owned(mended.bytes);
        }
        let header = riff
            .children(&demuxer.head)
            .find(|chunk| chunk.list == Some(HDRL))
            .ok_or_else(|| missing("AVI file: no header list"))?;
        demuxer.header = header;
        demuxer.read_header(&header)?;
        let movi = movi.ok_or_else(|| missing("AVI file: no movi list"))?;
        demuxer.first_movi = movi.offset;
        demuxer.read_indexes(&riff, &header, &movi);
        demuxer.finish_info();
        demuxer.rewind();
        Ok(demuxer)
    }

    fn empty(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Self {
        Self {
            data,
            head: Cow::Borrowed(data),
            limits,
            cancel: cancel.clone(),
            info: MediaInfo::default(),
            streams: Vec::new(),
            index: ChunkIndex::default(),
            index_chunk: None,
            is_index_compared: false,
            first_movi: 0,
            header: Chunk {
                id: LIST,
                list: Some(HDRL),
                offset: 0,
                start: 0,
                end: 0,
            },
            errors: Vec::new(),
            cursor: Cursor::default(),
            selected: None,
            #[cfg(feature = "rewrite")]
            last_kind: [0; 2],
            #[cfg(feature = "rewrite")]
            last_end: None,
            #[cfg(feature = "rewrite")]
            last_lost: 0,
        }
    }

    fn finish_info(&mut self) {
        for (number, stream) in self.streams.iter_mut().enumerate() {
            if stream.track.video().is_some() {
                let bytes = self.index.bytes_of(number);
                stream.track.byte_count = bytes.filter(|&bytes| bytes <= self.data.len() as u64);
                // fewer empty ones can stand for pictures that were packed with others
                let empty = self.index.empty_packets_of(number);
                let shown = stream.track.packet_count.and_then(|count| count.checked_sub(empty));
                if let Some(shown) = shown.filter(|&shown| (1..empty).contains(&shown)) {
                    stream.track.packet_count = Some(shown);
                }
            }
        }
        self.info.tracks = self.streams.iter().map(|stream| stream.track.clone()).collect();
        self.info.duration = self.info.tracks.iter().filter_map(|track| track.duration).max();
    }

    /// A damaged chunk before the list hides it from the walk, so the bytes are searched as well.
    fn find_movi(&self, riff: &Chunk) -> Option<Chunk> {
        riff.children(self.data)
            .find(|chunk| chunk.list == Some(MOVI))
            .or_else(|| {
                occurrences(self.data, 0, &MOVI, &self.cancel)
                    .filter_map(|name| Chunk::read(self.data, name.checked_sub(8)?).ok())
                    .find(|chunk| chunk.list == Some(MOVI))
            })
    }

    fn read_header(&mut self, header: &Chunk) -> Result<()> {
        let head = self.head.clone();
        for list in header.children(&head).filter(|chunk| chunk.list == Some(STRL)) {
            if self.streams.len() >= MAX_STREAMS {
                return Err(Error::LimitExceeded {
                    what: "number of streams",
                    limit: MAX_STREAMS as u64,
                });
            }
            let number = self.streams.len() as u32;
            let stream = parse_stream(&head, &list, number)?;
            self.streams.push(stream);
        }
        Ok(())
    }

    fn read_indexes(&mut self, riff: &Chunk, header: &Chunk, movi: &Chunk) {
        let mut reader = IndexReader::default();
        let mut has_index = false;
        let lists = header.children(&self.head).filter(|chunk| chunk.list == Some(STRL));
        for (stream, list) in lists.enumerate() {
            if let Some(index) = list.child(&self.head, INDX) {
                has_index = true;
                reader.read_open_dml(self.data, index.payload(&self.head), stream);
            }
        }
        if let Some(index) = riff.child(self.data, IDX1) {
            has_index = true;
            self.index_chunk = Some(index);
            reader.read_idx1(self.data, &index, movi);
        }
        self.index = ChunkIndex::new(reader.0);
        let flags = header
            .child(&self.head, AVIH)
            .and_then(|main| main.payload(&self.head).get(FLAGS_AT..)?.first_chunk().copied())
            .map_or(0, u32::from_le_bytes);
        if flags & HAS_INDEX != 0 && !has_index {
            self.errors.push(Error::Malformed {
                what: "AVI file: the index it announces is missing",
                offset: self.data.len() as u64,
            });
        }
    }

    /// Goes on at the next chunk of a known stream that another believable chunk follows.
    fn resynchronize(&mut self, from: usize) {
        let range = from..self.data.len().saturating_sub(8);
        self.cursor.position = first_place(range, &self.cancel, |offset| {
            self.is_believable(offset) && self.follows_believable(offset)
        })
        .unwrap_or(self.data.len());
    }

    /// Where the chunk behind this one begins. Some old programs left out the byte that fills up odd sizes.
    fn behind(&self, chunk: &Chunk) -> usize {
        let next = chunk.next();
        let is_unpadded = next != chunk.end && !self.is_believable(next) && self.is_believable(chunk.end);
        if is_unpadded { chunk.end } else { next }
    }

    /// Whether reading found nothing more behind this place although the index came before it: many programs fill the last sector
    /// of a file with whatever is in their memory.
    fn is_behind_all(&self, offset: usize) -> bool {
        self.cursor.position >= self.data.len() && self.index_chunk.is_some_and(|index| index.end <= offset)
    }

    fn is_believable(&self, offset: usize) -> bool {
        let Some(id) = self.data.get(offset..).and_then(|rest| rest.first_chunk::<4>()) else {
            return false;
        };
        let is_known = is_chunk_with_data(*id) && stream_of(*id).is_some_and(|stream| stream < self.streams.len())
            || is_auxiliary(*id);
        is_known
            && Chunk::read(self.data, offset).is_ok_and(|chunk| chunk.end <= self.data.len() || chunk.list.is_some())
    }

    fn follows_believable(&self, offset: usize) -> bool {
        Chunk::read(self.data, offset).is_ok_and(|chunk| {
            let next = if chunk.list.is_some() {
                chunk.start
            } else {
                self.behind(&chunk)
            };
            next >= self.data.len() || self.is_believable(next)
        })
    }

    /// The time of a chunk with so many bytes, which the next one of the stream follows. `None` when it holds nothing.
    fn count(&mut self, stream: usize, size: usize) -> Option<i64> {
        let Stream { track, sample_size, .. } = self.streams.get(stream)?;
        if size == 0 && matches!(track.kind, TrackKind::Audio { .. }) {
            return None;
        }
        let ticks = self.cursor.ticks.get_mut(stream)?;
        let time = *ticks;
        *ticks += match sample_size {
            0 => 1,
            sample => size as i64 / i64::from(*sample),
        };
        Some(time)
    }

    /// Goes to the last key chunk of a track at or before `pts` and counts the chunks of all others on the way. What the
    /// index knows is not looked at.
    fn go_to(&mut self, track: usize, pts: i64, index: &ChunkIndex) -> Result<()> {
        self.rewind();
        self.selected = Some(track);
        let mut best = self.cursor.clone();
        let mut entries = index.entries().iter().peekable();
        while self.cursor.position < self.data.len() {
            let position = self.cursor.position as u64;
            while entries.next_if(|entry| entry.offset < position).is_some() {}
            let before;
            let found = if let Some(entry) = entries.next_if(|entry| entry.offset == position) {
                let is_wanted = usize::from(entry.stream) == track;
                before = (is_wanted && entry.is_key).then(|| self.cursor.clone());
                self.cursor.last_chunk = Some((self.cursor.position, entry.size as usize));
                let chunk = Chunk::of_size(self.cursor.position, entry.size as usize);
                self.cursor.position = self.behind(&chunk);
                let time = if entry.is_packet {
                    self.count(entry.stream.into(), entry.size as usize)
                } else {
                    None
                };
                time.filter(|_| is_wanted).map(|time| (time, entry.is_key))
            } else {
                self.cancel.check()?;
                before = Some(self.cursor.clone());
                let packet = self.step().ok().flatten();
                packet.and_then(|packet| Some((packet.pts?, packet.key)))
            };
            match (found, before) {
                (Some((time, _)), _) if time > pts => break,
                (Some((_, true)), Some(before)) => best = before,
                _ => {}
            }
        }
        self.cursor = best;
        Ok(())
    }

    /// Whether the next chunk is one of this track.
    fn is_at_chunk_of(&self, track: usize) -> bool {
        let chunk = Chunk::read(self.data, self.cursor.position);
        chunk.is_ok_and(|chunk| stream_of(chunk.id) == Some(track) && is_chunk_with_data(chunk.id))
    }

    /// Reads one chunk; `None` when it holds no packet.
    fn step(&mut self) -> Result<Option<Packet<'a>>> {
        let offset = self.cursor.position;
        let hidden = self.hidden_chunk(offset);
        if hidden.is_some() && self.cursor.reported != Some(offset) {
            self.cursor.reported = Some(offset);
            return Err(Error::Malformed {
                what: "header of an AVI chunk",
                offset: offset as u64,
            });
        }
        let chunk = match hidden.map_or_else(|| Chunk::read(self.data, offset), Ok) {
            Ok(chunk) => chunk,
            Err(error) => {
                self.resynchronize(offset + 1);
                self.count_lost(offset);
                let skipped = self.data.get(offset..self.cursor.position).unwrap_or_default();
                return if skipped.iter().all(|&byte| byte == 0) || self.is_behind_all(offset) {
                    Ok(None)
                } else {
                    Err(error)
                };
            }
        };
        if matches!(chunk.list, Some(MOVI | REC)) || chunk.id == RIFF {
            self.cursor.position = chunk.start;
            return Ok(None);
        }
        if chunk.end > self.data.len() {
            // a size that is only wrong is told from a cut file by the chunks that still follow
            self.resynchronize(offset + 1);
            self.count_lost(offset);
            if stream_of(chunk.id).is_none() && self.is_behind_all(offset) {
                return Ok(None);
            }
            return Err(Error::Truncated {
                what: "RIFF chunk",
                offset: offset as u64,
            });
        }
        let stream = stream_of(chunk.id).filter(|_| is_chunk_with_data(chunk.id));
        let is_foreign = stream.map_or(!is_auxiliary(chunk.id), |stream| stream >= self.streams.len());
        if is_foreign && chunk.next() < self.data.len() && !self.is_believable(chunk.next()) {
            self.resynchronize(offset + 1);
            self.count_lost(offset);
            if self.is_behind_all(offset) {
                return Ok(None);
            }
            return Err(Error::Malformed {
                what: "RIFF chunk that does not belong here",
                offset: offset as u64,
            });
        }
        self.cursor.position = self.behind(&chunk);
        if is_foreign {
            self.count_lost(offset);
        }
        let Some((stream, number)) = stream.and_then(|number| Some((self.streams.get(number)?, number))) else {
            return Ok(None);
        };
        if !is_packet(chunk.id) {
            return Ok(None);
        }
        let size = chunk.len();
        let is_sound = matches!(stream.track.kind, TrackKind::Audio { .. });
        let (track, is_left_out) = (stream.track.id, stream.is_left_out);
        self.cursor.last_chunk = Some((offset, size));
        let Some(time) = self.count(number, size) else {
            return Ok(None);
        };
        if self.selected.is_some_and(|selected| selected != number) {
            return Ok(None);
        }
        if is_left_out {
            return Ok(None);
        }
        if size as u64 > self.limits.max_packet_bytes {
            return Err(Error::LimitExceeded {
                what: "chunk size in bytes",
                limit: self.limits.max_packet_bytes,
            });
        }
        #[cfg(feature = "rewrite")]
        {
            let [.., kind, format] = chunk.id;
            self.last_kind = [kind, format];
            self.last_end = self.cursor.ticks.get(number).copied();
            self.last_lost = self.cursor.lost.get_mut(number).map_or(0, std::mem::take);
        }
        Ok(Some(Packet {
            track,
            offset: chunk.start as u64,
            pts: Some(time),
            dts: Some(time),
            key: is_sound || self.index.is_key(number, offset),
            new_config: None,
            data: Cow::Borrowed(chunk.payload(self.data)),
        }))
    }
}

impl<'a> Demuxer<'a> for AviDemuxer<'a> {
    fn boxed_clone(&self) -> Box<dyn Demuxer<'a> + Send + 'a> {
        Box::new(self.clone())
    }

    fn info(&self) -> &MediaInfo {
        &self.info
    }

    /// Programs count the pictures while they record and write the number at the end.
    fn stated_length(&self) -> StatedLength {
        let mut pictures = self
            .streams
            .iter()
            .filter(|stream| stream.track.video().is_some())
            .peekable();
        let is_finished = pictures.peek().is_none() || pictures.any(|stream| stream.track.duration.is_some());
        if is_finished {
            StatedLength::Unneeded
        } else {
            StatedLength::Missing
        }
    }

    fn structure_errors(&self) -> &[Error] {
        &self.errors
    }

    fn verify_checksums(&mut self, enabled: bool) {
        if enabled {
            self.compare_index();
        }
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'a>>> {
        while self.cursor.position < self.data.len() {
            if let Some(packet) = self.step()? {
                return Ok(Some(packet));
            }
        }
        Ok(None)
    }

    fn rewind(&mut self) {
        self.selected = None;
        self.cursor = Cursor {
            position: self.first_movi,
            ticks: self.streams.iter().map(|stream| stream.start).collect(),
            lost: vec![0; self.streams.len()],
            last_chunk: None,
            reported: None,
        };
    }

    /// AVI has no table of times, so the chunks up to `pts` are counted, by the index as far as there is one.
    fn seek(&mut self, track: u32, pts: i64) -> Result<()> {
        let track = track as usize;
        let index = self.index.clone();
        self.go_to(track, pts, &index)?;
        if !index.entries().is_empty() && !self.is_at_chunk_of(track) {
            self.go_to(track, pts, &ChunkIndex::default())?;
        }
        Ok(())
    }
}
