//! Streams that lie in pieces inside of a file, such as MP3 in MPEG-TS or WAV: they are put together again and read like a bare file of their codec.

use std::sync::Arc;

use super::{ContainerFormat, Demuxer};
#[cfg(feature = "mpegts")]
use crate::input::ToldTime;
use crate::{
    control::LongList,
    error::{Error, Result},
    input::Input,
    media::{Packet, Track},
    problem::Problems,
    source::Source,
};

/// Codecs whose frames tell their length themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Mpeg,
    #[cfg_attr(not(feature = "mpegts"), expect(dead_code, reason = "only in MPEG-TS"))]
    Adts,
    Ac3,
}

/// Bytes of the stream that lie next to each other in the file.
#[derive(Debug, Clone, Copy)]
pub(super) struct Piece {
    pub(super) in_stream: u64,
    pub(super) in_file: u64,
}

/// In the order of the stream. A file of 800 MB may have four millions of them.
pub(super) type Pieces = LongList<Piece>;

pub(super) fn place_in_file(pieces: &[Piece], offset: u64) -> u64 {
    let index = pieces.partition_point(|piece| piece.in_stream <= offset);
    let piece = index.checked_sub(1).and_then(|index| pieces.get(index));
    piece.map_or(offset, |piece| piece.in_file + (offset - piece.in_stream))
}

/// The bytes of one stream as a source of their own.
pub(super) struct Stream<'a> {
    input: Input<'a>,
    /// Shared as it is, because there may be millions of them.
    pieces: Arc<Pieces>,
    size: u64,
    #[cfg(feature = "mpegts")]
    told_times: Arc<LongList<ToldTime>>,
    buffer: Vec<u8>,
    buffer_start: u64,
}

impl<'a> Stream<'a> {
    pub(super) const fn new(
        input: Input<'a>,
        pieces: Arc<Pieces>,
        size: u64,
        #[cfg(feature = "mpegts")] told_times: Arc<LongList<ToldTime>>,
    ) -> Self {
        Self {
            input,
            pieces,
            size,
            #[cfg(feature = "mpegts")]
            told_times,
            buffer: Vec::new(),
            buffer_start: 0,
        }
    }

    pub(super) fn into_input(self) -> Input<'a> {
        let control = self.input.control().clone();
        #[cfg(feature = "mpegts")]
        {
            let told_times = Arc::clone(&self.told_times);
            let mut input = Input::new(Box::new(self), control);
            input.told_times = told_times;
            input
        }
        #[cfg(not(feature = "mpegts"))]
        Input::new(Box::new(self), control)
    }
}

impl Source for Stream<'_> {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        const AHEAD_BYTES: u64 = 1 << 16;
        let end = offset.saturating_add(len as u64).min(self.size);
        let buffer_end = self.buffer_start + self.buffer.len() as u64;
        if offset < self.buffer_start || end > buffer_end {
            self.buffer.clear();
            self.buffer_start = offset;
            let wanted = end.max(offset.saturating_add(AHEAD_BYTES)).min(self.size);
            let mut index = self
                .pieces
                .partition_point(|piece| piece.in_stream <= offset)
                .saturating_sub(1);
            let mut position = offset;
            while position < wanted {
                let Some(piece) = self.pieces.get(index) else {
                    break;
                };
                index += 1;
                let piece_end = self.pieces.get(index).map_or(self.size, |next| next.in_stream);
                let bytes = (piece_end.min(wanted) - position) as usize;
                let place = piece.in_file + (position - piece.in_stream);
                self.buffer
                    .extend_from_slice(self.input.exactly(place, bytes, "a packet of MPEG-TS")?);
                position += bytes as u64;
            }
        }
        let start = offset.saturating_sub(self.buffer_start) as usize;
        let len = end.saturating_sub(offset) as usize;
        Ok(self
            .buffer
            .get(start..)
            .and_then(|rest| rest.get(..len))
            .unwrap_or_default())
    }
}

/// Reads the stream with the demuxer of its codec, but tells places in the file.
struct PiecesDemuxer<'a> {
    format: ContainerFormat,
    stream: Box<dyn Demuxer + 'a>,
    pieces: Arc<Pieces>,
    source_size: u64,
    problems: Problems,
}

/// `problems` are those of the container.
pub(super) fn open<'a>(
    stream: Stream<'a>,
    (format, kind): (ContainerFormat, Kind),
    problems: Problems,
) -> Result<Box<dyn Demuxer + 'a>> {
    let source_size = stream.input.size();
    let pieces = Arc::clone(&stream.pieces);
    let stream = open_stream(kind, stream.into_input()).map_err(|error| moved(&pieces, error))?;
    Ok(Box::new(PiecesDemuxer {
        format,
        stream,
        pieces,
        source_size,
        problems,
    }))
}

pub(crate) fn open_stream(kind: Kind, input: Input<'_>) -> Result<Box<dyn Demuxer + '_>> {
    match kind {
        #[cfg(feature = "mp3")]
        Kind::Mpeg => super::mpeg::open(input, 0),
        #[cfg(feature = "aac")]
        Kind::Adts => super::adts::open(input, 0),
        #[cfg(feature = "ac3")]
        Kind::Ac3 => super::ac3::open(input, 0),
        #[cfg(not(all(feature = "mp3", feature = "aac", feature = "ac3")))]
        _ => {
            drop(input);
            Err(Error::unsupported("the codec of the sound is not part of this build"))
        }
    }
}

/// The same error with its place in the file.
fn moved(pieces: &[Piece], error: Error) -> Error {
    match error.offset() {
        Some(offset) => error.at_offset(place_in_file(pieces, offset)),
        None => error,
    }
}

impl Demuxer for PiecesDemuxer<'_> {
    fn format(&self) -> ContainerFormat {
        self.format
    }

    fn source_size(&self) -> u64 {
        self.source_size
    }

    fn tracks(&self) -> &[Track] {
        self.stream.tracks()
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        let pieces = &self.pieces;
        let packet = self.stream.next_packet().map_err(|error| moved(pieces, error))?;
        Ok(packet.map(|packet| Packet {
            offset: place_in_file(pieces, packet.offset),
            ..packet
        }))
    }

    fn seek(&mut self, track: u32, time: i64) -> Result<()> {
        self.stream.seek(track, time)
    }

    fn take_problems(&mut self) -> Problems {
        let mut problems = std::mem::take(&mut self.problems);
        let mut of_stream = self.stream.take_problems();
        of_stream.move_places(|offset| place_in_file(&self.pieces, offset));
        problems.append(&mut of_stream);
        problems
    }
}
