//! Going on behind damage.

use alloc::vec::Vec;

use super::{
    MatroskaDemuxer, STREAM_REACH,
    block::{self, Block},
    ebml::Element,
    ids::{BLOCK, BLOCK_GROUP, CLUSTER, SIMPLE_BLOCK, is_harmless, is_top},
};
use crate::{
    error::{Error, Result},
    input::Input,
};

impl MatroskaDemuxer<'_> {
    /// Goes to the next cluster or block behind damage and returns the error to report. When bytes are missing, the last block may have led beyond some good ones.
    pub(super) fn recover(&mut self, position: u64, error: Error) -> Result<Error> {
        for clock in &mut self.walk.clocks {
            clock.timing.reset();
        }
        self.walk.cluster_end = None;
        let told_end = self.walk.told_end.take().filter(|&end| end > position);
        self.has_lost_bytes = false;
        // What was found before may have turned out to be nothing.
        let from = self
            .walk
            .last
            .unwrap_or(position)
            .min(position)
            .max(self.walk.recovered);
        let from = if self.is_stream {
            from.max(position.saturating_sub(STREAM_REACH))
        } else {
            from
        };
        if let Some(place) = self.find_next(from + 1)? {
            self.walk.position = place;
            self.walk.recovered = place;
            // It may be in another cluster.
            (self.walk.is_time_new, self.walk.has_told_time) = (true, false);
            if let Some(end) = told_end {
                self.has_lost_bytes = !self.is_end_of_cluster(end)?;
            }
            return Ok(error);
        }
        self.walk.position = self.end;
        if core::mem::take(&mut self.missing) > 0 {
            return Ok(Error::truncated("the rest of the sound is missing", self.end));
        }
        Ok(error)
    }

    /// Whether a cluster may end at a place, which it does not when bytes in it are missing.
    fn is_end_of_cluster(&mut self, place: u64) -> Result<bool> {
        if place >= self.end {
            // It may also be the file that ends too early.
            return Ok(place == self.end);
        }
        if self.is_stream && place.saturating_sub(self.walk.position) > STREAM_REACH {
            return Ok(true);
        }
        match Element::read(&mut self.input, place..self.end) {
            Ok(next) => Ok(next.is_some_and(|next| next.id == CLUSTER || is_harmless(next.id))),
            Err(error) if error.is_damage() => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn find_next(&mut self, mut position: u64) -> Result<Option<u64>> {
        const PIECE_BYTES: usize = 1 << 12;
        const MARKER: [u8; 4] = CLUSTER.to_be_bytes();
        loop {
            self.learn_end();
            if position >= self.end {
                return Ok(None);
            }
            let data = self.input.up_to(position, PIECE_BYTES + MARKER.len())?;
            let cluster = memchr::memmem::find(data, &MARKER);
            let blocks = data
                .get(..cluster.unwrap_or(PIECE_BYTES).min(data.len()))
                .unwrap_or_default();
            let blocks: Vec<_> = memchr::memchr2_iter(SIMPLE_BLOCK as u8, BLOCK_GROUP as u8, blocks).collect();
            for place in blocks {
                if self.is_block(position + place as u64)? {
                    return Ok(Some(position + place as u64));
                }
            }
            if let Some(place) = cluster {
                return Ok(Some(position + place as u64));
            }
            position += PIECE_BYTES as u64;
        }
    }

    /// Whether a block of a known track is here, with another element or the end behind it.
    fn is_block(&mut self, position: u64) -> Result<bool> {
        let read = |input: &mut Input<'_>, place| match Element::read(input, place) {
            Err(error) if error.is_damage() => Ok(None),
            result => result,
        };
        let Some(element) = read(&mut self.input, position..self.end)? else {
            return Ok(false);
        };
        let Some(end) = element.end().filter(|&end| end <= self.end) else {
            return Ok(false);
        };
        if self.is_stream && end - position > STREAM_REACH {
            return Ok(false);
        }
        let has_successor = end == self.end
            || read(&mut self.input, end..self.end)?
                .is_some_and(|next| matches!(next.id, SIMPLE_BLOCK | BLOCK_GROUP | CLUSTER) || is_top(next.id));
        if !has_successor {
            return Ok(false);
        }
        let block = if element.id == BLOCK_GROUP {
            read(&mut self.input, element.place(end))?.filter(|block| block.id == BLOCK)
        } else {
            Some(element)
        };
        let Some(place) = block.map(|block| block.place(end)) else {
            return Ok(false);
        };
        let bytes = place.end - place.start;
        let len = bytes.min(block::MAX_HEADER_BYTES as u64) as usize;
        let found = Block::parse(self.input.exactly(place.start, len, "a block of packets")?, bytes);
        Ok(found.is_some_and(|found| self.streams.iter().any(|stream| stream.number == found.track)))
    }
}
