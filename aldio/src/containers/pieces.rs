//! Streams that lie in pieces inside of a file, such as MP3 in MPEG-TS or WAV: they are put together again and read like a bare file of their codec.

use alloc::{boxed::Box, sync::Arc, vec::Vec};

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
    #[cfg_attr(
        not(any(feature = "mpegts", feature = "wav")),
        expect(dead_code, reason = "only in MPEG-TS, WAV and AVI")
    )]
    Adts,
    Ac3,
    #[cfg_attr(
        not(any(feature = "mpegts", feature = "wav")),
        expect(dead_code, reason = "only in MPEG-TS, WAV and AVI")
    )]
    Dts,
    /// TrueHD or MLP.
    #[cfg(feature = "mpegps")]
    TrueHd,
    /// AAC as in broadcasts.
    #[cfg(feature = "mpegts")]
    Latm,
    /// With what a descriptor tells about the channels.
    #[cfg(feature = "mpegts")]
    Opus(u8),
    #[cfg(feature = "mpegts")]
    BluRayPcm,
    /// As SMPTE ST 302 describes it.
    #[cfg(feature = "mpegts")]
    StudioPcm,
}

/// Bytes of the stream that lie next to each other in the file.
#[derive(Debug, Clone, Copy)]
pub(super) struct Piece {
    pub(super) in_stream: u64,
    pub(super) in_file: u64,
}

/// Set in the place of a piece that is silence instead of bytes of the file.
const SILENCE_FLAG: u64 = 1 << 63;

impl Piece {
    /// `place` is where the silence belongs in the file.
    #[cfg(any(feature = "avi", feature = "mpegps", all(feature = "wav", feature = "repair")))]
    pub(super) const fn silence(in_stream: u64, place: u64) -> Self {
        Self {
            in_stream,
            in_file: place | SILENCE_FLAG,
        }
    }

    pub(super) const fn is_silence(self) -> bool {
        self.in_file & SILENCE_FLAG != 0
    }

    /// Where a byte of the stream lies in the file.
    pub(super) const fn place_of(self, in_stream: u64) -> u64 {
        if self.is_silence() {
            self.in_file & !SILENCE_FLAG
        } else {
            self.in_file + (in_stream - self.in_stream)
        }
    }
}

/// In the order of the stream. A file of 800 MB may have four millions of them.
pub(super) type Pieces = LongList<Piece>;

pub(super) fn place_in_file(pieces: &[Piece], offset: u64) -> u64 {
    let index = pieces.partition_point(|piece| piece.in_stream <= offset);
    let piece = index.checked_sub(1).and_then(|index| pieces.get(index));
    piece.map_or(offset, |piece| piece.place_of(offset))
}

/// The bytes of one stream as a source of their own.
pub(super) struct Stream<'a> {
    input: Input<'a>,
    /// Shared as it is, because there may be millions of them.
    pieces: Arc<Pieces>,
    size: u64,
    #[cfg(feature = "mpegts")]
    told_times: Arc<LongList<ToldTime>>,
    #[cfg(feature = "mpegts")]
    ends_anywhere: bool,
    /// What pieces of silence consist of.
    silent_byte: u8,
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
            #[cfg(feature = "mpegts")]
            ends_anywhere: false,
            silent_byte: 0,
            buffer: Vec::new(),
            buffer_start: 0,
        }
    }

    /// For containers that are recorded or split without a look at the frames.
    #[cfg(feature = "mpegts")]
    pub(super) fn ending_anywhere(self, ends_anywhere: bool) -> Self {
        Self { ends_anywhere, ..self }
    }

    #[cfg(feature = "avi")]
    pub(super) fn with_silence(self, silent_byte: u8) -> Self {
        Self { silent_byte, ..self }
    }

    pub(super) fn into_input(self) -> Input<'a> {
        let control = self.input.control().clone();
        #[cfg(feature = "mpegts")]
        {
            let told_times = Arc::clone(&self.told_times);
            let ends_anywhere = self.ends_anywhere;
            let mut input = Input::new(Box::new(self), control);
            input.told_times = told_times;
            input.ends_anywhere = ends_anywhere;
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
                if piece.is_silence() {
                    self.buffer.resize(self.buffer.len() + bytes, self.silent_byte);
                } else {
                    let place = piece.place_of(position);
                    self.buffer
                        .extend_from_slice(self.input.exactly(place, bytes, "a packet of the sound")?);
                }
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

/// Sound in one piece of a source that only goes forward. Its end counts as unknown until it is reached, so that nobody looks there first.
#[cfg(feature = "wav")]
struct OpenSound<'a> {
    input: Input<'a>,
    start: u64,
    /// What the container tells, `u64::MAX` less the start when it does not know.
    told_bytes: u64,
    bytes: Option<u64>,
}

#[cfg(feature = "wav")]
impl Source for OpenSound<'_> {
    fn size(&self) -> u64 {
        self.bytes.unwrap_or(u64::MAX)
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        let left = self.told_bytes.saturating_sub(offset);
        let wanted = usize::try_from(left).map_or(len, |left| left.min(len));
        let place = self.start.saturating_add(offset.min(self.told_bytes));
        if self.input.up_to(place, wanted)?.len() < len {
            let there = self.input.size().saturating_sub(self.start);
            self.bytes = Some(self.told_bytes.min(there));
        }
        self.input.up_to(place, wanted)
    }
}

/// Reads frames that lie in one piece of a stream whose end is not known.
#[cfg(feature = "wav")]
pub(super) fn open_live<'a>(
    input: Input<'a>,
    place: core::ops::Range<u64>,
    (format, kind): (ContainerFormat, Kind),
    problems: Problems,
) -> Result<Box<dyn Demuxer + 'a>> {
    // The others look at the whole sound first.
    if !matches!(kind, Kind::Mpeg | Kind::Adts | Kind::Ac3) {
        return Err(Error::unsupported(
            "this codec in a container from a stream whose end is not known",
        ));
    }
    let pieces: Arc<Pieces> = Arc::new(
        Vec::from([Piece {
            in_stream: 0,
            in_file: place.start,
        }])
        .into(),
    );
    let control = input.control().clone();
    let sound = OpenSound {
        input,
        start: place.start,
        told_bytes: place.end - place.start,
        bytes: None,
    };
    let stream = open_stream(kind, Input::new(Box::new(sound), control)).map_err(|error| moved(&pieces, error))?;
    Ok(Box::new(PiecesDemuxer {
        format,
        stream,
        pieces,
        source_size: u64::MAX,
        problems,
    }))
}

/// Reads the stream in blocks. `file` describes the stream as if it were a file of its own.
#[cfg(any(feature = "avi", feature = "mpegps"))]
pub(super) fn open_blocks<'a>(
    stream: Stream<'a>,
    file: super::blocks::BlockFile,
    problems: Problems,
) -> Box<dyn Demuxer + 'a> {
    let format = file.container;
    open_with(stream, format, problems, |input| {
        Box::new(super::blocks::BlockDemuxer::new(input, file, Problems::default()))
    })
}

/// Reads the stream with a demuxer that `open` makes for it.
#[cfg(any(feature = "avi", feature = "mpegps"))]
pub(super) fn open_with<'a>(
    stream: Stream<'a>,
    format: ContainerFormat,
    problems: Problems,
    open: impl FnOnce(Input<'a>) -> Box<dyn Demuxer + 'a>,
) -> Box<dyn Demuxer + 'a> {
    Box::new(PiecesDemuxer {
        format,
        source_size: stream.input.size(),
        pieces: Arc::clone(&stream.pieces),
        stream: open(stream.into_input()),
        problems,
    })
}

pub(crate) fn open_stream(kind: Kind, input: Input<'_>) -> Result<Box<dyn Demuxer + '_>> {
    match kind {
        #[cfg(feature = "mp3")]
        Kind::Mpeg => super::mpeg::open(input, 0),
        #[cfg(feature = "aac")]
        Kind::Adts => super::adts::open(input, 0),
        #[cfg(all(feature = "aac", feature = "mpegts"))]
        Kind::Latm => super::latm::open(input),
        #[cfg(feature = "ac3")]
        Kind::Ac3 => super::ac3::open(input, 0),
        #[cfg(feature = "dts")]
        Kind::Dts => super::dts::open(input, 0),
        #[cfg(all(feature = "truehd", feature = "mpegps"))]
        Kind::TrueHd => super::truehd::open(input, 0),
        #[cfg(all(feature = "opus", feature = "mpegts"))]
        Kind::Opus(channels) => super::mpeg_ts::opus::open(input, channels),
        #[cfg(feature = "mpegts")]
        Kind::BluRayPcm => super::mpeg_ts::blu_ray::open(input),
        #[cfg(feature = "mpegts")]
        Kind::StudioPcm => super::mpeg_ts::studio::open(input),
        #[cfg(not(all(
            feature = "mp3",
            feature = "aac",
            feature = "ac3",
            feature = "dts",
            any(feature = "opus", not(feature = "mpegts")),
            any(feature = "truehd", not(feature = "mpegps"))
        )))]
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
        let mut problems = core::mem::take(&mut self.problems);
        let mut of_stream = self.stream.take_problems();
        of_stream.move_places(|offset| place_in_file(&self.pieces, offset));
        problems.append(&mut of_stream);
        problems
    }
}
