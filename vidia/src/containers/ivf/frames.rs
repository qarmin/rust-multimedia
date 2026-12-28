//! The headers of the frames, and how to find the next one where one is damaged.

use std::ops::Range;

use crate::{error::Result, limits::Cancel};

/// Size and time.
pub(super) const FRAME_HEADER: usize = 12;
/// Ticks that two frames may lie apart. Damaged times are almost always farther away.
const LONGEST_PAUSE: u64 = 1 << 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Frame {
    /// Where its header is.
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) pts: u64,
}

impl Frame {
    /// `None` when the file ends before the frame does.
    pub(super) fn at(data: &[u8], start: usize) -> Option<Self> {
        let header: &[u8; FRAME_HEADER] = data.get(start..)?.first_chunk()?;
        let [a, b, c, d, pts @ ..] = *header;
        let size = u32::from_le_bytes([a, b, c, d]) as usize;
        let end = (start + FRAME_HEADER)
            .checked_add(size)
            .filter(|&end| end <= data.len())?;
        Some(Self {
            start,
            end,
            pts: u64::from_le_bytes(pts),
        })
    }

    /// The time in the header at `start`, whatever the size there says.
    pub(super) fn time_at(data: &[u8], start: usize) -> Option<u64> {
        const SIZE_BYTES: usize = 4;
        let time = data.get(start + SIZE_BYTES..)?.first_chunk()?;
        Some(u64::from_le_bytes(*time))
    }

    pub(super) const fn data(&self) -> Range<usize> {
        self.start + FRAME_HEADER..self.end
    }

    /// Whether `next` can be shown after it.
    pub(super) fn is_before(&self, next: &Self) -> bool {
        next.pts
            .checked_sub(self.pts)
            .is_some_and(|pause| pause <= LONGEST_PAUSE)
    }
}

/// Whether frames follow each other from here on, so many that chance does not make them.
pub(super) fn has_frames(data: &[u8], start: usize) -> bool {
    const ENOUGH: usize = 3;
    let mut last: Option<Frame> = None;
    for found in 0..ENOUGH {
        let position = last.map_or(start, |frame| frame.end);
        let Some(frame) = Frame::at(data, position) else {
            // the last one of the file has no other to compare with
            let is_last = position == data.len() && last.is_some_and(|last| last.pts <= LONGEST_PAUSE);
            return found > 1 || is_last;
        };
        if frame.data().is_empty() || last.is_some_and(|last| !last.is_before(&frame)) {
            return false;
        }
        last = Some(frame);
    }
    true
}

/// The first place in `range` from which on frames follow each other.
pub(super) fn next_frames(data: &[u8], mut range: Range<usize>, cancel: &Cancel) -> Result<Option<usize>> {
    const PLACES_AT_ONCE: usize = 1 << 16;
    while !range.is_empty() {
        cancel.check()?;
        let part = range.start..range.end.min(range.start + PLACES_AT_ONCE);
        range.start = part.end;
        if let Some(place) = part.into_iter().find(|&place| has_frames(data, place)) {
            return Ok(Some(place));
        }
    }
    Ok(None)
}
