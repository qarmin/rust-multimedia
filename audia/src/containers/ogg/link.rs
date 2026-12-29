//! One link of a chain: logical streams that begin and end together. Most files have only one.

use alloc::{vec, vec::Vec};
use core::ops::Range;

use super::{
    codec::{Headers, Timing},
    page::{self, Page},
};
use crate::{
    control::Stage,
    error::{Error, Result},
    input::Input,
    media::Track,
};

/// A stream of sound.
#[derive(Debug)]
pub(super) struct Stream {
    pub(super) serial: u32,
    pub(super) track: Track,
    pub(super) timing: Timing,
    /// Position of the first packet, below 0 when its start is not to be played.
    pub(super) first: i64,
    /// Position of the first sample to be played.
    pub(super) origin: i64,
    /// Position behind the last sample.
    pub(super) end: i64,
    /// Time of `origin` in the whole chain.
    pub(super) base: i64,
}

#[derive(Debug)]
pub(super) struct Link {
    pub(super) start: u64,
    /// Pages with sound, behind the headers.
    pub(super) pages: Range<u64>,
    pub(super) streams: Vec<Stream>,
    /// Of all streams, whatever they hold.
    serials: Vec<u32>,
    /// Has a stream that only describes the others, which `oggmux` of GStreamer writes on request.
    #[cfg(feature = "repair")]
    pub(super) has_skeleton: bool,
}

/// A stream whose headers are being read.
struct Opening {
    serial: u32,
    headers: Headers,
    packet: Vec<u8>,
}

impl Link {
    /// Reads the headers at the start of a link.
    pub(super) fn open(input: &mut Input<'_>, start: u64, end: u64) -> Result<Self> {
        #[cfg(feature = "repair")]
        const SKELETON: &[u8] = b"fishead\0";
        let mut serials = Vec::new();
        #[cfg(feature = "repair")]
        let mut has_skeleton = false;
        let mut openings: Vec<Opening> = Vec::new();
        let mut offset = start;
        let mut data_start = start;
        while offset < end {
            let are_complete = !openings.is_empty() && openings.iter().all(|opening| opening.headers.are_complete());
            let page = match page::read(input, offset)? {
                Some(page) => page,
                // The first page with sound is damaged. Of FLAC a search for single frames finds more than whole pages would give.
                None if are_complete && !openings.iter().any(|opening| opening.headers.is_flac()) => break,
                None => return Err(Error::damaged("a page with headers is broken", offset)),
            };
            if page.is_first() {
                serials.push(page.serial);
                let piece = page.pieces().next();
                let len = piece.map_or(0, |piece| piece.len);
                let packet = input.exactly(piece.map_or(offset, |piece| piece.offset), len, "a header")?;
                #[cfg(feature = "repair")]
                {
                    has_skeleton |= packet.starts_with(SKELETON);
                }
                openings.extend(Headers::new(packet).map(|headers| Opening {
                    serial: page.serial,
                    headers,
                    packet: Vec::new(),
                }));
            } else if are_complete || openings.is_empty() {
                break;
            } else if let Some(opening) = openings.iter_mut().find(|opening| opening.serial == page.serial) {
                opening.add_page(input, &page)?;
            }
            offset = page.end();
            data_start = offset;
        }
        if serials.is_empty() {
            return Err(Error::damaged(
                "the file does not begin with the start of a stream",
                start,
            ));
        }
        if openings.is_empty() {
            return Err(Error::unsupported("Ogg without sound that is known").at_offset(start));
        }
        let mut streams = Vec::new();
        for opening in openings {
            let track = opening.headers.into_track();
            let (track, timing) = track.map_err(|fault| Error::damaged(fault, start))?;
            streams.push(Stream {
                serial: opening.serial,
                track,
                timing,
                first: 0,
                origin: 0,
                end: 0,
                base: 0,
            });
        }
        Ok(Self {
            start,
            pages: data_start..end,
            streams,
            serials,
            #[cfg(feature = "repair")]
            has_skeleton,
        })
    }

    #[cfg(feature = "repair")]
    pub(super) fn has_only_sound(&self) -> bool {
        self.serials.len() == self.streams.len() + usize::from(self.has_skeleton)
    }

    /// Like [`Self::open`] in a stream whose end is not known.
    pub(super) fn open_endless(input: &mut Input<'_>, start: u64) -> Result<Self> {
        let mut link = Self::open(input, start, u64::MAX)?;
        let window = link.pages.clone();
        for stream in &mut link.streams {
            stream.find_first(input, window.clone())?;
            stream.end = stream.origin;
        }
        Ok(link)
    }

    /// The link behind this one, of which everything was read.
    pub(super) fn next_open(&self, input: &mut Input<'_>, start: u64) -> Result<Self> {
        let mut next = Self::open_endless(input, start)?;
        for (stream, before) in next.streams.iter_mut().zip(&self.streams) {
            stream.base = before.next_base(stream);
        }
        Ok(next)
    }

    /// Finds the places of the first and the last sample of every stream. Returns false when the end belongs to another link.
    pub(super) fn measure(&mut self, input: &mut Input<'_>) -> Result<bool> {
        for stream in &mut self.streams {
            stream.find_first(input, self.pages.clone())?;
        }
        let mut window = 2 * page::MAX_BYTES as u64;
        loop {
            let len = self.pages.end - self.pages.start;
            let start = self.pages.end - window.min(len);
            let mut has_other = false;
            // The next link may have the same number, when a file was written twice.
            let mut has_start = false;
            let mut found = vec![None; self.streams.len()];
            let mut next = page::find(input, start..self.pages.end)?;
            while let Some(page) = next {
                has_other = !self.serials.contains(&page.serial);
                has_start |= page.is_first();
                for (stream, found) in self.streams.iter().zip(&mut found) {
                    if stream.serial == page.serial {
                        *found = page.position.or(*found);
                    }
                }
                next = page_behind(input, &page, self.pages.end)?;
            }
            if has_other || has_start {
                return Ok(false);
            }
            if window >= len || found.iter().all(Option::is_some) {
                for (stream, found) in self.streams.iter_mut().zip(found) {
                    stream.end = found.unwrap_or(stream.origin).max(stream.origin);
                }
                return Ok(true);
            }
            window *= 4;
        }
    }

    /// Walks over all pages up to the next link and ends this one there. Returns whether there is one.
    pub(super) fn measure_to_next(&mut self, input: &mut Input<'_>) -> Result<bool> {
        for stream in &mut self.streams {
            stream.end = stream.origin;
        }
        let mut next = page::find(input, self.pages.clone())?;
        while let Some(page) = next {
            let size = input.size();
            input.control().report_in(Stage::Opening, page.offset, size);
            if page.is_first() {
                self.pages.end = page.offset;
                return Ok(true);
            }
            let stream = self.streams.iter_mut().find(|stream| stream.serial == page.serial);
            if let (Some(stream), Some(position)) = (stream, page.position) {
                stream.end = position.max(stream.origin);
            }
            next = page_behind(input, &page, self.pages.end)?;
        }
        Ok(false)
    }
}

/// The next page that is whole.
pub(super) fn page_behind(input: &mut Input<'_>, page: &Page, end: u64) -> Result<Option<Page>> {
    if page.end() >= end {
        return Ok(None);
    }
    match page::read(input, page.end())? {
        Some(page) => Ok(Some(page)),
        None => page::find(input, page.end() + 1..end),
    }
}

impl Opening {
    fn add_page(&mut self, input: &mut Input<'_>, page: &Page) -> Result<()> {
        for piece in page.pieces() {
            let limit = input.control().limits.max_packet_bytes;
            if self.packet.len() + piece.len > limit {
                return Err(Error::limit("the size of a header", limit as u64));
            }
            self.packet
                .extend_from_slice(input.exactly(piece.offset, piece.len, "a header")?);
            if piece.is_end {
                if !self.headers.are_complete() {
                    self.headers.add(&self.packet);
                } else if self.headers.is_old_flac() {
                    return Err(
                        Error::unsupported("old FLAC in Ogg with sound in a page with headers").at_offset(page.offset)
                    );
                }
                self.packet.clear();
            }
        }
        Ok(())
    }
}

impl Stream {
    /// Looks at the first page that tells its position.
    pub(super) fn find_first(&mut self, input: &mut Input<'_>, pages: Range<u64>) -> Result<()> {
        let mut samples = 0;
        let mut packet = Vec::new();
        let mut next = page::find(input, pages.clone())?;
        while let Some(page) = next {
            input.control().cancel.check()?;
            if page.serial == self.serial {
                for piece in page.pieces() {
                    // The length of the block is in the first bytes.
                    if packet.len() < page::MAX_BYTES {
                        packet.extend_from_slice(input.exactly(piece.offset, piece.len, "a packet")?);
                    }
                    if piece.is_end {
                        samples += i64::from(self.timing.duration(&packet).unwrap_or(0));
                        packet.clear();
                    }
                }
                if let Some(position) = page.position {
                    // The only page of a short stream may end before its last packet does.
                    let is_short = page.is_last() && position < samples;
                    self.first = if is_short { 0 } else { position.saturating_sub(samples) };
                    self.origin = self.first.max(0).saturating_add(self.timing.skip());
                    break;
                }
            }
            next = page_behind(input, &page, pages.end)?;
        }
        self.timing.reset();
        Ok(())
    }

    /// Time of the first sample of a stream that follows this one.
    pub(super) fn next_base(&self, next: &Self) -> i64 {
        let end = self.base.saturating_add(self.samples());
        self.track.time_base.to_samples(end, next.track.sample_rate)
    }

    /// Samples to be played.
    pub(super) const fn samples(&self) -> i64 {
        self.end.saturating_sub(self.origin)
    }
}
