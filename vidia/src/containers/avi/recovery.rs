//! Finding the headers of an AVI file whose beginning is lost.

use super::{
    AviDemuxer, ChunkIndex, HDRL, IndexReader, MOVI, STRL,
    chunk::{Chunk, IDX1, LIST},
};
use crate::{Cancel, Limits, containers::Demuxer, search::occurrences};

const CHUNK_HEADER: usize = 8;
/// The search for lost headers gives up after this many places that look like one.
const MAX_CANDIDATES: usize = 1000;

impl<'a> AviDemuxer<'a> {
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
        (!demuxer.streams.is_empty()).then_some(demuxer)
    }
}
