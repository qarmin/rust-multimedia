//! Cuts pages into packets and gives these their times.

use alloc::{format, vec::Vec};
#[cfg(feature = "repair")]
use core::ops::Range;

#[cfg(feature = "repair")]
use super::codec::Timing;
use super::{
    OggDemuxer, Ready, State,
    link::Stream,
    page::{self, Page},
};
#[cfg(feature = "repair")]
use crate::{codecs::flac::FrameHeader, crc::Crc16};
use crate::{
    error::{Error, Result},
    input::Input,
    media::Trim,
};

impl OggDemuxer<'_> {
    /// Reads pages until a packet is ready; false at the end.
    pub(super) fn fill(&mut self) -> Result<bool> {
        self.data.clear();
        while self.ready.is_empty() {
            let Some(link) = self.links.get(self.link) else {
                return Ok(false);
            };
            let mut end = link.pages.end;
            if end == u64::MAX {
                // Nothing but reading tells where a stream ends.
                self.input.up_to(self.offset, 1)?;
                end = self.close_link(self.input.size());
            }
            if self.offset >= end {
                let has_partial = self.states.iter_mut().any(|state| state.partial.take().is_some());
                let has_next = self.link + 1 < self.links.len();
                if has_next {
                    self.enter_link(self.link + 1, true);
                }
                if has_partial {
                    return Err(Error::truncated("the last packet of a stream has no end", end));
                }
                if !has_next {
                    return Ok(false);
                }
                continue;
            }
            match page::read(&mut self.input, self.offset)? {
                Some(page) if self.is_endless && page.is_first() => self.add_link(&page)?,
                Some(page) => {
                    if self.is_endless {
                        self.move_end(&page);
                    }
                    self.take_page(&page)?;
                }
                None => self.skip_damage(end)?,
            }
        }
        Ok(true)
    }

    /// Ends the current link, whose end was not known before.
    fn close_link(&mut self, end: u64) -> u64 {
        if let Some(link) = self.links.get_mut(self.link) {
            link.pages.end = end;
        }
        end
    }

    /// The sound of a stream lasts at least up to this page.
    fn move_end(&mut self, page: &Page) {
        let streams = self.links.get_mut(self.link).map(|link| &mut link.streams[..]);
        let stream = streams
            .unwrap_or_default()
            .iter_mut()
            .find(|stream| stream.serial == page.serial);
        if let Some((stream, position)) = stream.zip(page.position) {
            stream.end = position.max(stream.origin);
        }
    }

    /// Another link of a stream begins with this page, whose length was not known when it was opened.
    fn add_link(&mut self, page: &Page) -> Result<()> {
        let Some(last) = self.links.get(self.link) else {
            return Ok(());
        };
        let next = match last.next_open(&mut self.input, page.offset) {
            Ok(next) => next,
            Err(error) => {
                self.offset = page.end();
                return Err(error);
            }
        };
        self.close_link(page.offset);
        self.links.push(next);
        Ok(())
    }

    /// Goes to the next page behind bytes that are none.
    fn skip_damage(&mut self, end: u64) -> Result<()> {
        let start = self.offset;
        let next = page::find(&mut self.input, start + 1..end)?;
        let end = end.min(self.input.size());
        self.offset = next.map_or(end, |page| page.offset);
        if next.is_none() && self.input.is_zeros(start..end)? {
            return Ok(());
        }
        #[cfg(feature = "repair")]
        self.rescue(start..self.offset)?;
        let is_cut = next.is_none() && self.input.up_to(start, page::MARKER.len())? == page::MARKER;
        if let Some(link) = self.links.get_mut(self.link) {
            for (stream, state) in link.streams.iter_mut().zip(&mut self.states) {
                state.lose(stream);
                state.sequence = None;
            }
        }
        Err(if is_cut {
            Error::truncated("the last page is not complete", start)
        } else {
            Error::damaged(format!("{} bytes are no page", self.offset - start), start)
        })
    }

    /// Takes whole frames of FLAC, which have checksums of their own, out of damaged pages.
    #[cfg(feature = "repair")]
    fn rescue(&mut self, part: Range<u64>) -> Result<()> {
        const MOST_RESCUED_BYTES: usize = 1 << 24;
        let Some(rescued) = &mut self.rescued else {
            return Ok(());
        };
        let stream = self.links.get(self.link).and_then(|link| link.streams.first());
        let Some((stream, state)) = stream.zip(self.states.first_mut()) else {
            return Ok(());
        };
        if !matches!(stream.timing, Timing::Flac { .. }) {
            return Ok(());
        }
        let limit = self.input.control().limits.max_packet_bytes;
        let mut partial = state.partial.take();
        let mut bytes: usize = rescued.iter().map(|(_, frame)| frame.len()).sum();
        let mut place = part.start;
        while place < part.end
            && let Some(page) = page::read_damaged(&mut self.input, place)?
        {
            place = page.end();
            for (index, piece) in page.pieces().enumerate() {
                let begun = partial.take();
                if piece.offset + piece.len as u64 > part.end || bytes > MOST_RESCUED_BYTES {
                    return Ok(());
                }
                let data = self.input.exactly(piece.offset, piece.len, "a packet")?;
                let (offset, frame) = if index == 0 && page.is_continued() {
                    let Some((offset, mut start)) = begun.filter(|(_, start)| start.len() + piece.len <= limit) else {
                        continue;
                    };
                    start.extend_from_slice(data);
                    (offset, start)
                } else {
                    (piece.offset, data.to_vec())
                };
                if !piece.is_end {
                    partial = Some((offset, frame));
                } else if FrameHeader::parse(&frame).is_some() && Crc16::of(&frame).is_zero() {
                    bytes += frame.len();
                    rescued.push((offset, frame));
                }
            }
        }
        Ok(())
    }

    /// Cuts a page into packets. When pages are missing in front of it, it is left for the next call.
    fn take_page(&mut self, page: &Page) -> Result<()> {
        let streams = self.links.get_mut(self.link).map(|link| &mut link.streams[..]);
        let mut streams = streams.unwrap_or_default().iter_mut().zip(&mut self.states).zip(0..);
        let Some(((stream, state), track)) = streams.find(|((stream, _), _)| stream.serial == page.serial) else {
            self.offset = page.end();
            return Ok(());
        };
        if state.recent.contains(page) {
            self.offset = page.end();
            return Err(Error::damaged("a page is there twice", page.offset));
        }
        let expected = state.sequence.replace(page.sequence.wrapping_add(1));
        let is_jump = expected.is_some_and(|expected| expected != page.sequence);
        let has_partial = state.partial.is_some();
        // Numbers may be wrong as long as the packets fit together.
        let is_torn = expected.is_some() && has_partial != page.is_continued();
        if is_torn || is_jump && !state.is_followed_by(stream, page, &mut self.input)? {
            state.lose(stream);
            state.sequence = Some(page.sequence);
            let error = if is_jump {
                Error::damaged("pages are missing", page.offset)
            } else {
                Error::damaged("a packet has no end", page.offset)
            };
            return Err(error);
        }
        self.offset = page.end();
        state.recent.add(page);

        let first = self.ready.len();
        let mut samples = 0;
        let limit = self.input.control().limits.max_packet_bytes;
        for (index, piece) in page.pieces().enumerate() {
            let bytes = self.input.exactly(piece.offset, piece.len, "a packet")?;
            let start = self.data.len();
            let mut offset = piece.offset;
            if index == 0 && page.is_continued() {
                // Without its start the packet is of no use.
                let Some((first_offset, mut partial)) = state.partial.take() else {
                    continue;
                };
                if partial.len() + piece.len > limit {
                    return Err(Error::limit("the size of a packet", limit as u64).at_offset(first_offset));
                }
                if !piece.is_end {
                    partial.extend_from_slice(bytes);
                    state.partial = Some((first_offset, partial));
                    continue;
                }
                offset = first_offset;
                self.data.extend(partial);
            } else if !piece.is_end {
                state.partial = Some((offset, bytes.to_vec()));
                continue;
            }
            self.data.extend_from_slice(bytes);
            if self.data.len() == start {
                continue;
            }
            let duration = stream.timing.duration(self.data.get(start..).unwrap_or_default());
            samples += i64::from(duration.unwrap_or(0));
            self.ready.push_back(Ready {
                track,
                offset,
                data: start..self.data.len(),
                time: 0,
                duration,
                trim: Trim::default(),
            });
        }
        state.set_times(stream, page, samples, self.ready.iter_mut().skip(first));
        Ok(())
    }
}

impl State {
    /// The next packet does not follow the last one.
    fn lose(&mut self, stream: &mut Stream) {
        self.partial = None;
        self.is_sure = false;
        stream.timing.reset();
    }

    /// Whether a page goes on exactly where the last one ended, whatever its number says.
    fn is_followed_by(&self, stream: &Stream, page: &Page, input: &mut Input<'_>) -> Result<bool> {
        let Some(position) = page.position else {
            return Ok(true);
        };
        let mut timing = stream.timing.clone();
        let mut samples = 0;
        let mut partial = self.partial.as_ref().map(|(_, data)| data.clone()).unwrap_or_default();
        for piece in page.pieces().filter(|piece| piece.is_end) {
            partial.extend_from_slice(input.exactly(piece.offset, piece.len, "a packet")?);
            samples += i64::from(timing.duration(&partial).unwrap_or(0));
            partial.clear();
        }
        let end = self.position.saturating_add(samples);
        Ok(self.is_sure && (end == position || page.is_last() && end > position))
    }

    /// The position of a page is the end of its last packet.
    fn set_times<'r>(
        &mut self,
        stream: &Stream,
        page: &Page,
        samples: i64,
        packets: impl DoubleEndedIterator<Item = &'r mut Ready>,
    ) {
        let mut packets: Vec<_> = packets.collect();
        if packets.is_empty() {
            return;
        }
        let expected = self.position.saturating_add(samples);
        let end = page.position.unwrap_or(expected);
        let start = if self.is_sure && end <= expected {
            self.position
        } else {
            let start = end.saturating_sub(samples).max(self.position);
            let first = packets.first().and_then(|packet| packet.duration).unwrap_or(0);
            let is_cut = page.is_last() && stream.timing.has_steady_packets();
            // The last packet may be longer than what is to be played, the lost ones were whole.
            let lost = start - self.position;
            let whole = u64::try_from(lost)
                .unwrap_or(0)
                .next_multiple_of(u64::from(first).max(1));
            let whole = self.position.saturating_add_unsigned(whole);
            if is_cut && whole < end { whole } else { start }
        };
        let mut unwanted = if page.is_last() {
            start.saturating_add(samples).saturating_sub(end).max(0)
        } else {
            0
        };
        self.is_sure = true;
        let (mut time, mut last) = (start, start);
        for packet in &mut packets {
            last = time;
            let played = time.saturating_sub(stream.origin).saturating_add(stream.base);
            if stream.base > 0 {
                // It would sound over the end of the link before.
                let early = u32::try_from(stream.origin.saturating_sub(time).max(0)).unwrap_or(u32::MAX);
                packet.trim.start = early.min(packet.duration.unwrap_or(0));
            }
            let trimmed = i64::from(packet.trim.start);
            packet.time = played.max(self.reached.saturating_sub(trimmed));
            self.reached = packet.time.saturating_add(trimmed);
            time = time.saturating_add(i64::from(packet.duration.unwrap_or(0)));
        }
        // A wrong position does not lead back.
        self.position = if page.is_last() || end <= start {
            time
        } else {
            end.max(last)
        };
        for packet in packets.iter_mut().rev() {
            let duration = packet.duration.unwrap_or(0);
            packet.trim.end = u32::try_from(unwanted).unwrap_or(u32::MAX).min(duration);
            unwanted -= i64::from(packet.trim.end);
        }
    }
}
