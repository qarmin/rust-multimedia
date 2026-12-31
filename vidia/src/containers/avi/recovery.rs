//! Finding the headers of an AVI file whose beginning is lost.

use super::{
    AviDemuxer, ChunkIndex, HDRL, IndexReader, MOVI, STRL,
    chunk::{Chunk, IDX1, LIST},
    index::stream_of,
    is_chunk_with_data,
};
use crate::{Cancel, Limits, containers::Demuxer, media::TrackKind, search::occurrences};

const CHUNK_HEADER: usize = 8;
/// The search for lost headers gives up after this many places that look like one.
const MAX_CANDIDATES: usize = 1000;

impl<'a> AviDemuxer<'a> {
    /// Whether the first chunks are of the kinds that the streams have. They are not when the description of the first one is lost.
    fn fits_chunks(&self) -> bool {
        const MOST_CHUNKS: usize = 100;
        let mut position = self.first_movi;
        for _ in 0..MOST_CHUNKS {
            let Ok(chunk) = Chunk::read(self.data, position) else {
                break;
            };
            if chunk.list.is_some() {
                position = chunk.start;
                continue;
            }
            position = chunk.next();
            let Some(number) = stream_of(chunk.id).filter(|_| is_chunk_with_data(chunk.id)) else {
                continue;
            };
            let is_sound = chunk.id.ends_with(b"wb");
            let is_picture = matches!(chunk.id, [_, _, b'd', b'b' | b'c']);
            let fits = self.streams.get(number).is_some_and(|stream| match stream.track.kind {
                TrackKind::Video(_) => !is_sound,
                TrackKind::Audio { .. } => !is_picture,
                TrackKind::Other => true,
            });
            if !fits {
                return false;
            }
        }
        true
    }

    /// Finds stream headers and data anywhere in the file, for files whose beginning is damaged.
    pub(crate) fn recover(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Option<Self> {
        let list_at = |name: usize| {
            let chunk = Chunk::read(data, name.checked_sub(CHUNK_HEADER)?).ok()?;
            chunk.list.is_some().then_some(chunk)
        };
        let first_stream = occurrences(data, 0, &STRL, cancel)
            .take(MAX_CANDIDATES)
            .find_map(list_at)?;
        let movi = occurrences(data, 0, &MOVI, cancel)
            .take(MAX_CANDIDATES)
            .find_map(list_at)?;
        let header = Chunk {
            id: LIST,
            list: Some(HDRL),
            offset: first_stream.offset,
            start: first_stream.offset,
            end: movi.offset,
        };
        let mut demuxer = Self::empty(data, limits, cancel);
        demuxer.header = header;
        demuxer.read_header(&header).ok()?;
        demuxer.first_movi = movi.offset;
        if let Some(index) = Chunk::read(data, movi.next()).ok().filter(|chunk| chunk.id == IDX1) {
            let mut reader = IndexReader::default();
            reader.read_idx1(data, &index, &movi);
            demuxer.index = ChunkIndex::new(reader.0);
        }
        demuxer.finish_info();
        demuxer.rewind();
        (!demuxer.streams.is_empty() && demuxer.fits_chunks()).then_some(demuxer)
    }
}
