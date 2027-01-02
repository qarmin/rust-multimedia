//! Finding the headers of an AVI file whose beginning is lost.

use std::iter;

use super::{
    AviDemuxer, ChunkIndex, HDRL, IndexReader, MOVI, STRL,
    chunk::{Chunk, IDX1, LIST},
    index::stream_of,
    is_chunk_with_data,
};
use crate::{
    Cancel, Limits,
    containers::Demuxer,
    media::TrackKind,
    search::{first_place, occurrences},
};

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
            .find_map(list_at);
        let header = Chunk {
            id: LIST,
            list: Some(HDRL),
            offset: first_stream.offset,
            start: first_stream.offset,
            end: movi.map_or(data.len(), |movi| movi.offset),
        };
        let mut demuxer = Self::empty(data, limits, cancel);
        demuxer.header = header;
        demuxer.read_header(&header).ok()?;
        if let Some(movi) = movi {
            demuxer.first_movi = movi.offset;
            if let Some(index) = Chunk::read(data, movi.next()).ok().filter(|chunk| chunk.id == IDX1) {
                let mut reader = IndexReader::default();
                reader.read_idx1(data, &index, &movi);
                demuxer.index = ChunkIndex::new(reader.0);
            }
        } else {
            demuxer.begin_at_row(first_stream.start)?;
        }
        demuxer.finish_info();
        demuxer.rewind();
        (!demuxer.streams.is_empty() && demuxer.fits_chunks()).then_some(demuxer)
    }

    /// For files that lost the header of the list with the packets: it begins where the first of them lies.
    fn begin_at_row(&mut self, from: usize) -> Option<()> {
        /// Chunks of streams in a row that are no accident.
        const LEAST: usize = 5;
        let chunk_at = |offset: usize| {
            let chunk = Chunk::read(self.data, offset).ok()?;
            let is_of_stream = is_chunk_with_data(chunk.id) && stream_of(chunk.id)? < self.streams.len();
            (is_of_stream && chunk.end <= self.data.len()).then_some(chunk)
        };
        let row = |start: usize| {
            let chunks = iter::successors(chunk_at(start), |chunk| chunk_at(self.behind(chunk)));
            chunks.take(LEAST).collect::<Vec<_>>()
        };
        let first = first_place(from..self.data.len(), &self.cancel, |start| row(start).len() == LEAST)?;
        let mut reader = IndexReader::default();
        let index = occurrences(self.data, first, &IDX1, &self.cancel).last();
        if let Some(index) = index.and_then(|offset| Chunk::read(self.data, offset).ok()) {
            reader.read_idx1_of_row(self.data, &index, &row(first));
        }
        self.index = ChunkIndex::new(reader.0);
        // the index still knows the packets that were lost in front of the row
        let indexed = self.index.entries().first();
        let indexed = indexed.and_then(|entry| usize::try_from(entry.offset).ok());
        self.first_movi = indexed.map_or(first, |indexed| indexed.min(first));
        Some(())
    }
}

#[cfg(all(test, feature = "mpeg4"))]
mod tests {
    use std::{fs, path::Path};

    use super::*;

    #[test]
    fn packets_are_found_without_the_header_of_their_list() {
        const DAMAGED: usize = 512;
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/avi/open_gops.avi");
        let mut data = fs::read(path).unwrap();
        let cancel = Cancel::default();
        let packets = |mut demuxer: AviDemuxer<'_>| {
            let mut packets = Vec::new();
            while demuxer.cursor.position < demuxer.data.len() {
                if let Ok(Some(packet)) = demuxer.next_packet() {
                    packets.push((packet.pts, packet.offset, packet.data.len()));
                }
            }
            packets
        };
        let whole = packets(AviDemuxer::new(&data, Limits::default(), &cancel).unwrap());
        let list = data.windows(MOVI.len()).position(|name| name == MOVI).unwrap() - CHUNK_HEADER;
        data[list..list + DAMAGED].fill(0xA5);
        AviDemuxer::new(&data, Limits::default(), &cancel).unwrap_err();
        let found = packets(AviDemuxer::recover(&data, Limits::default(), &cancel).unwrap());
        assert_eq!(
            found,
            whole[1..],
            "the first one lost its header, the others keep their times"
        );
    }
}
