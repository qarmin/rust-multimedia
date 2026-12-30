//! Whether the index says the same as the chunks.

use super::{AviDemuxer, chunk::Chunk, index::stream_of, is_chunk_with_data};
use crate::error::Error;

impl AviDemuxer<'_> {
    /// Reports chunks that the index does not know, or about which it says something else, although it knows those around them. Only few of them can be
    /// damage: some programs write whole indexes that fit nothing.
    pub(super) fn compare_index(&mut self) {
        const LEAST_AGREEING: usize = 10;
        if std::mem::replace(&mut self.is_index_compared, true) {
            return;
        }
        let entries = self.index.entries();
        let agrees = |place: u64, size: u32, stream: u8| {
            let chunk = Chunk::read(self.data, usize::try_from(place).ok()?).ok()?;
            let is_same = chunk.len() == size as usize && stream_of(chunk.id) == Some(stream.into());
            (is_same && is_chunk_with_data(chunk.id)).then_some(chunk)
        };
        let mut place = self.first_place();
        let mut wrong = 0;
        let mut missing = Vec::new();
        for entry in entries.iter().filter(|entry| entry.is_packet) {
            if let Some(chunk) = agrees(entry.offset, entry.size, entry.stream) {
                // the chunks between this entry and the one before it are not in the index
                missing.extend(place.filter(|&place| self.is_one_chunk(place, entry.offset)));
                place = Some(self.behind(&chunk));
            } else {
                wrong += 1;
            }
        }
        let index = self.index_chunk.map(|index| index.offset as u64);
        missing.extend(place.filter(|&place| index.is_some_and(|index| self.is_one_chunk(place, index))));
        let is_mostly_right = |count: usize| count * LEAST_AGREEING < entries.len();
        if let Some(&place) = missing.first()
            && is_mostly_right(missing.len())
            && is_mostly_right(wrong)
        {
            self.errors.push(Error::Malformed {
                what: "AVI file: the index does not know a chunk",
                offset: place as u64,
            });
        }
    }

    fn first_place(&self) -> Option<usize> {
        let list = Chunk::read(self.data, self.first_movi).ok()?;
        list.list.is_some().then_some(list.start)
    }

    /// Whether exactly one chunk of a stream lies between the two places.
    fn is_one_chunk(&self, from: usize, to: u64) -> bool {
        Chunk::read(self.data, from).is_ok_and(|chunk| {
            let is_of_stream = stream_of(chunk.id).is_some_and(|stream| stream < self.streams.len());
            is_of_stream && is_chunk_with_data(chunk.id) && self.behind(&chunk) as u64 == to
        })
    }
}
