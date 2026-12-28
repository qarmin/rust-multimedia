//! MP3 in old files of QuickTime, whose tables count single samples of sound instead of frames, so that only the frames themselves tell where they are.

use alloc::vec::Vec;
use core::ops::Range;

use super::{super::entry::Block, Chunk, Rest, SampleTable, Sizes};
use crate::{
    codecs::mpeg::header::FrameHeader,
    error::{Error, Result},
    input::Input,
};

/// Samples of a table that are shorter than any frame of layer III are no frames.
const SHORTEST_FRAME_BYTES: u32 = 24;

#[derive(Debug, Clone, Copy)]
struct Place {
    part: usize,
    offset: u64,
}

/// The bytes of all chunks as one stream.
struct Stream {
    parts: Vec<Range<u64>>,
    /// Whether the file ends before the last chunk does.
    is_cut_off: bool,
}

impl Stream {
    /// `None` when the chunks have more bytes than the file, so that some lie above each other.
    fn new(input: &Input<'_>, chunks: impl Iterator<Item = Range<u64>>) -> Result<Option<Self>> {
        let size = input.size();
        let mut stream = Self {
            parts: Vec::new(),
            is_cut_off: false,
        };
        let mut bytes = 0;
        for (index, chunk) in chunks.enumerate() {
            input.control().cancel.check_step(index)?;
            stream.is_cut_off |= chunk.end > size;
            let chunk = chunk.start..chunk.end.min(size);
            if chunk.is_empty() {
                continue;
            }
            bytes += chunk.end - chunk.start;
            if bytes > size {
                return Ok(None);
            }
            match stream.parts.last_mut() {
                Some(last) if last.end == chunk.start => last.end = chunk.end,
                _ => stream.parts.push(chunk),
            }
        }
        Ok(Some(stream))
    }

    fn start(&self) -> Option<Place> {
        let offset = self.parts.first()?.start;
        Some(Place { part: 0, offset })
    }

    /// The bytes from `place` on, in the pieces in which they lie, and what follows them. `None` when there are less.
    fn take(&self, mut place: Place, mut bytes: u64, mut add: impl FnMut(Range<u64>)) -> Option<Option<Place>> {
        loop {
            let part = self.parts.get(place.part)?;
            let there = bytes.min(part.end - place.offset);
            add(place.offset..place.offset + there);
            bytes -= there;
            place.offset += there;
            if place.offset == part.end {
                place.part += 1;
                let next = self.parts.get(place.part);
                if let Some(next) = next {
                    place.offset = next.start;
                } else {
                    return (bytes == 0).then_some(None);
                }
            }
            if bytes == 0 {
                return Some(Some(place));
            }
        }
    }

    /// The frame at `place` with its length, when it belongs to the stream of `first`.
    fn frame(
        &self,
        input: &mut Input<'_>,
        place: Place,
        first: Option<FrameHeader>,
    ) -> Result<Option<(FrameHeader, u64)>> {
        let mut pieces = Vec::with_capacity(1);
        if self
            .take(place, FrameHeader::BYTES as u64, |piece| pieces.push(piece))
            .is_none()
        {
            return Ok(None);
        }
        let mut bytes = Vec::with_capacity(FrameHeader::BYTES);
        for piece in pieces {
            bytes.extend_from_slice(input.up_to(piece.start, (piece.end - piece.start) as usize)?);
        }
        let header = FrameHeader::parse(&bytes).filter(|header| first.is_none_or(|first| header.is_same_stream(first)));
        Ok(header.and_then(|header| Some((header, header.frame_bytes(None)? as u64))))
    }

    /// The next place with two frames in a row, and the bytes in front of it.
    fn search(
        &self,
        input: &mut Input<'_>,
        mut place: Place,
        first: Option<FrameHeader>,
    ) -> Result<(Option<Place>, u64)> {
        let cancel = input.control().cancel.clone();
        let mut bytes = 0;
        while let Some(next) = self.take(place, 1, |_| {}).flatten() {
            cancel.check_step(bytes as usize)?;
            bytes += 1;
            place = next;
            if let Some((header, len)) = self.frame(input, place, first)?
                && let Some(behind) = self.take(place, len, |_| {})
                && let Some(behind) = behind
                && self.frame(input, behind, Some(header))?.is_some()
            {
                return Ok((Some(place), bytes));
            }
        }
        Ok((None, bytes + 1))
    }
}

impl SampleTable {
    /// Makes one sample of every frame, when the table counts the samples inside of them. `block` tells how many bytes of a chunk belong to how many samples.
    pub(in super::super) fn find_frames(&mut self, input: &mut Input<'_>, block: Block) -> Result<()> {
        let is_counted = matches!(self.sizes, Sizes::Fixed(size) if size < SHORTEST_FRAME_BYTES.min(block.bytes));
        if !is_counted || block.samples == 0 {
            return Ok(());
        }
        if input.is_endless() {
            return Err(Error::unsupported(
                "MP3 whose frames are not listed, from a stream whose end is not known",
            ));
        }
        let start = self.chunks.first().map_or(0, |chunk| chunk.offset);
        let ends = self.chunks.iter().skip(1).map(|chunk| chunk.first);
        let chunks = self.chunks.iter().zip(ends.chain([self.samples])).map(|(chunk, end)| {
            let samples = end.saturating_sub(chunk.first);
            let bytes = samples.saturating_mul(block.bytes.into()) / u64::from(block.samples);
            chunk.offset..chunk.offset.saturating_add(bytes)
        });
        let Some(stream) = Stream::new(input, chunks)? else {
            return Err(Error::damaged("the chunks have more bytes than the file", start));
        };
        let ticks = self.runs.first().map_or(1, |run| run.duration);
        let told_end = self.end;
        *self = Self {
            sizes: Sizes::Each(Vec::new()),
            descriptions: core::mem::take(&mut self.descriptions),
            ..Self::default()
        };
        self.add_frames(input, &stream, (block, ticks))?;
        if stream.is_cut_off {
            let missing = u32::try_from(told_end.saturating_sub(self.end)).unwrap_or(0);
            self.add_sample(input.size()..input.size() + 1, missing, &mut None);
        }
        Ok(())
    }

    fn add_frames(&mut self, input: &mut Input<'_>, stream: &Stream, (block, ticks): (Block, u32)) -> Result<()> {
        let cancel = input.control().cancel.clone();
        let mut first = None;
        let mut last_end = None;
        let mut next = stream.start();
        let mut pieces: Vec<Range<u64>> = Vec::new();
        while let Some(place) = next {
            cancel.check_step(self.samples as usize)?;
            pieces.clear();
            if let Some((header, bytes)) = stream.frame(input, place, first)? {
                let Some(behind) = stream.take(place, bytes, |piece| pieces.push(piece)) else {
                    // The program that wrote the file stopped inside of the last frame.
                    return Ok(());
                };
                next = behind;
                first.get_or_insert(header);
                let mut pieces = pieces.iter().cloned();
                if let Some(start) = pieces.next() {
                    let sample = self.samples;
                    self.add_sample(start, header.samples().saturating_mul(ticks), &mut last_end);
                    self.rests.extend(pieces.map(|piece| Rest {
                        sample,
                        offset: piece.start,
                        bytes: (piece.end - piece.start) as usize,
                    }));
                }
                continue;
            }
            let (found, bytes) = stream.search(input, place, first)?;
            next = found;
            if found.is_none() && bytes < u64::from(block.bytes) {
                return Ok(());
            }
            // The decoder tells what is wrong with these bytes.
            let _ = stream.take(place, bytes, |piece| pieces.push(piece));
            if let Some(piece) = pieces.first() {
                let samples = bytes.saturating_mul(block.samples.into()) / u64::from(block.bytes);
                let duration = u32::try_from(samples).unwrap_or(u32::MAX).saturating_mul(ticks);
                self.add_sample(piece.clone(), duration, &mut last_end);
            }
        }
        Ok(())
    }

    fn add_sample(&mut self, place: Range<u64>, duration: u32, last_end: &mut Option<u64>) {
        let bytes = u32::try_from(place.end - place.start).unwrap_or(u32::MAX);
        if last_end.replace(place.end) != Some(place.start) {
            self.chunks.push(Chunk {
                offset: place.start,
                first: self.samples,
                description: 0,
            });
        }
        if let Sizes::Each(sizes) = &mut self.sizes {
            sizes.push(bytes);
        }
        self.add_run(self.samples, duration);
        self.end = self.end.saturating_add(duration.into());
        self.samples += 1;
    }
}
