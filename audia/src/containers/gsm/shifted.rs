//! Bare GSM 06.10 in which bytes are missing, so that all later frames lie in other places than their numbers tell.

use alloc::{borrow::Cow, vec::Vec};
use core::ops::Range;

use super::{PACKING, has_mark};
use crate::{
    containers::{ContainerFormat, Demuxer},
    error::{Error, Result},
    input::Input,
    media::{Packet, Track, Trim},
    problem::Problems,
};

pub(crate) const FRAME_BYTES: u64 = PACKING.packet_bytes() as u64;
const FRAME: usize = FRAME_BYTES as usize;
const FRAME_SAMPLES: u64 = PACKING.packet_samples() as u64;
/// So many frames have to follow each other in a new place, because every sixteenth byte looks like the start of one.
const SURE_FRAMES: usize = 8;
/// How far behind a frame without its mark the next good one is searched for.
const SEARCH_BYTES: usize = 1 << 10;

/// Part of a file with a gap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Piece {
    pub(crate) place: Range<u64>,
    /// How many frames there were, or are.
    pub(crate) frames: u64,
    pub(crate) is_good: bool,
}

impl Piece {
    const fn good(place: Range<u64>) -> Self {
        Self {
            frames: (place.end - place.start) / FRAME_BYTES,
            place,
            is_good: true,
        }
    }

    const fn lost(place: Range<u64>) -> Self {
        Self {
            frames: (place.end - place.start).div_ceil(FRAME_BYTES),
            place,
            is_good: false,
        }
    }

    /// Whether whole frames lie here, even when one has no mark.
    const fn has_frames(&self) -> bool {
        self.is_good || (self.place.end - self.place.start).is_multiple_of(FRAME_BYTES)
    }
}

/// Walks over all frames from `start` to the end of the last whole one; `None` when they all are in line.
pub(crate) fn find_pieces(input: &mut Input<'_>, start: u64) -> Result<Option<Vec<Piece>>> {
    let size = input.size();
    let mut pieces = Vec::new();
    let mut is_shifted = false;
    let mut good = start;
    let mut place = start;
    while place + FRAME_BYTES <= size {
        if has_mark(input.up_to(place, 1)?) {
            place += FRAME_BYTES;
            continue;
        }
        // The bytes may be missing inside of the frame in front, which looked good.
        let suspect = if place > good { place - FRAME_BYTES } else { place };
        let lost = match find_next(input, place, suspect)? {
            Some(next) => {
                is_shifted = true;
                suspect..next
            }
            None => place..place + FRAME_BYTES,
        };
        if lost.start > good {
            pieces.push(Piece::good(good..lost.start));
        }
        (good, place) = (lost.end, lost.end);
        pieces.push(Piece::lost(lost));
    }
    if place > good {
        pieces.push(Piece::good(good..place));
    }
    Ok(is_shifted.then_some(pieces))
}

/// The marks of frames that follow each other from the start of `data` on, `None` when there are too few of them.
fn marks(data: &[u8]) -> Option<impl Iterator<Item = bool>> {
    let (frames, _) = data.get(..SURE_FRAMES * FRAME)?.as_chunks::<FRAME>();
    Some(frames.iter().map(|frame| has_mark(frame)))
}

/// Where frames go on behind `suspect` when those behind `place` are not in line any more.
fn find_next(input: &mut Input<'_>, place: u64, suspect: u64) -> Result<Option<u64>> {
    let following = input.up_to(place + FRAME_BYTES, SURE_FRAMES * FRAME)?;
    let in_line = marks(following).map(|marks| marks.filter(|&mark| mark).count());
    if in_line.is_none_or(|count| count * 2 >= SURE_FRAMES) {
        return Ok(None);
    }
    let left = input.size().saturating_sub(suspect);
    let data = input.up_to(suspect, SEARCH_BYTES + SURE_FRAMES * FRAME)?;
    let goes_on = |&offset: &usize| {
        let mut marks = data.get(offset..).and_then(marks);
        marks.as_mut().is_some_and(|marks| marks.all(|mark| mark))
    };
    let fits_the_end = |&offset: &usize| left.saturating_sub(offset as u64).is_multiple_of(FRAME_BYTES);
    // Steady sound may have the mark in other bytes of all frames as well.
    let found = (1..SEARCH_BYTES)
        .find(|offset| fits_the_end(offset) && goes_on(offset))
        .or_else(|| (1..SEARCH_BYTES).find(goes_on));
    Ok(found.map(|offset| suspect + offset as u64))
}

/// Hands out the frames with the times that they had before the bytes got lost.
#[derive(Debug)]
pub(super) struct ShiftedDemuxer<'a> {
    input: Input<'a>,
    tracks: [Track; 1],
    /// Never empty, each with the number of its first frame.
    pieces: Vec<(u64, Piece)>,
    next: u64,
    problems: Problems,
}

impl<'a> ShiftedDemuxer<'a> {
    /// The pieces tell the length of `track`.
    pub(super) fn new(input: Input<'a>, track: Track, pieces: Vec<Piece>, problems: Problems) -> Self {
        let mut count = 0;
        let numbered = pieces.into_iter().map(|piece| {
            let first = count;
            count += piece.frames;
            (first, piece)
        });
        let pieces = numbered.collect();
        Self {
            input,
            tracks: [Track {
                samples: Some(count * FRAME_SAMPLES),
                ..track
            }],
            pieces,
            next: 0,
            problems,
        }
    }
}

impl Demuxer for ShiftedDemuxer<'_> {
    fn format(&self) -> ContainerFormat {
        ContainerFormat::Gsm
    }

    fn source_size(&self) -> u64 {
        self.input.size()
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        let number = self.next;
        let index = self.pieces.partition_point(|&(first, _)| first <= number);
        let piece = index.checked_sub(1).and_then(|index| self.pieces.get(index));
        let Some((first, piece)) = piece.filter(|(first, piece)| number < first + piece.frames) else {
            return Ok(None);
        };
        if !piece.has_frames() {
            self.next = first + piece.frames;
            return Err(Error::damaged(
                "bytes are missing between two frames",
                piece.place.start,
            ));
        }
        self.next += 1;
        let offset = piece.place.start + (number - first) * FRAME_BYTES;
        let data = self.input.exactly(offset, FRAME, "the sound")?;
        Ok(Some(Packet {
            track: self.tracks[0].id,
            offset,
            time: Some((number * FRAME_SAMPLES).cast_signed()),
            duration: Some(FRAME_SAMPLES),
            trim: Trim::default(),
            new_track: None,
            data: Cow::Borrowed(data),
        }))
    }

    fn seek(&mut self, _track: u32, time: i64) -> Result<()> {
        self.next = u64::try_from(time).unwrap_or(0) / FRAME_SAMPLES;
        Ok(())
    }

    fn take_problems(&mut self) -> Problems {
        core::mem::take(&mut self.problems)
    }
}
