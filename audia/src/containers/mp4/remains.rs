//! What can still be read of a file whose boxes or tables are wrong.

use alloc::vec::Vec;
use core::ops::Range;

use super::{
    boxes::{self, BoxPlace},
    fragments,
    movie::{self, SoundTrack},
};
use crate::{
    error::{Error, ErrorKind, Result},
    input::Input,
};

const MOVIE: &[u8; 4] = b"moov";

#[derive(Debug)]
pub(crate) struct Remains {
    pub(crate) file_type: Option<Range<u64>>,
    /// The body of `moov`.
    pub(crate) movie: Option<Range<u64>>,
    /// What may hold sound.
    pub(crate) region: Range<u64>,
    /// Where the sound should have ended, as its box tells.
    pub(crate) declared_end: Option<u64>,
    pub(crate) sounds: Vec<SoundTrack>,
    /// Tracks of any kind.
    pub(crate) tracks: usize,
    pub(crate) has_fragments: bool,
    /// Whether the lengths in the description are those of the whole sound. In front of fragments they are 0, and without `mvhd` the unit of the edit list is not known.
    pub(crate) has_lengths: bool,
    /// How far bytes behind a gap in a fragment were moved against its description.
    pub(crate) shifts: Vec<i64>,
}

/// A whole `moov` in a part of the file.
fn find_movie(input: &mut Input<'_>, place: Range<u64>) -> Result<Option<BoxPlace>> {
    let size = input.size();
    let mut movie = boxes::search(input, place, *MOVIE, |input, found| {
        Ok(boxes::find(input, &found.body, &[*b"mvhd"])?.is_some())
    })?;
    if let Some(movie) = &mut movie
        && let Some(end) = boxes::end_of_movie(input, movie, size)?
    {
        movie.body.end = end;
    }
    Ok(movie)
}

fn has_tracks(input: &mut Input<'_>, movie: &BoxPlace) -> Result<bool> {
    let children = boxes::all(input, movie.body.clone())?;
    Ok(children.iter().any(|part| part.kind == *b"trak"))
}

/// The tracks in a part of the file when the box around them or the header in front of them is broken, as if they were in a box without a header.
fn find_tracks(input: &mut Input<'_>, place: Range<u64>) -> Result<Option<BoxPlace>> {
    const KNOWN: [&[u8; 4]; 8] = [b"mvhd", b"trak", b"mvex", b"udta", b"iods", b"meta", b"free", b"skip"];
    let size = input.size();
    let header = boxes::search(input, place.clone(), *b"mvhd", |_, found| Ok(!found.is_wrong_header()))?;
    let start = match header {
        Some(header) => Some(header),
        None => boxes::search(input, place, *b"trak", |input, found| {
            Ok(boxes::find(input, &found.body, &[*b"mdia"])?.is_some())
        })?,
    };
    let Some(start) = start.map(|found| found.start) else {
        return Ok(None);
    };
    let children = boxes::all(input, start..size)?.into_iter();
    let children: Vec<_> = children
        .take_while(|part| part.missing == 0 && KNOWN.contains(&&part.kind))
        .collect();
    let end = children.last().map(|last| last.body.end);
    Ok(end
        .filter(|_| children.iter().any(|part| part.kind == *b"trak"))
        .map(|end| BoxPlace {
            kind: *MOVIE,
            start,
            body: start..end,
            missing: 0,
            moved: 0,
        }))
}

/// Leaves out boxes that hold only the texts of chapters, which would be taken for the first or the last sound.
fn without_texts(input: &mut Input<'_>, parts: Vec<BoxPlace>) -> Result<Vec<BoxPlace>> {
    let mut kept = Vec::with_capacity(parts.len());
    for part in parts {
        if part.kind != *b"mdat" || part.missing > 0 || !has_only_texts(input, part.body.clone())? {
            kept.push(part);
        }
    }
    Ok(kept)
}

/// Whether texts with a length in front and the mark of UTF-8 behind fill a place, as `tags` writes them.
fn has_only_texts(input: &mut Input<'_>, mut place: Range<u64>) -> Result<bool> {
    const MARK: &[u8] = b"\0\0\0\x0cencd\0\0\x01\0";
    if place.is_empty() {
        return Ok(false);
    }
    while !place.is_empty() {
        let Some(&len) = input.up_to(place.start, size_of::<u16>())?.first_chunk() else {
            return Ok(false);
        };
        let mark = place.start + (size_of::<u16>() + usize::from(u16::from_be_bytes(len))) as u64;
        if input.up_to(mark, MARK.len())? != MARK {
            return Ok(false);
        }
        place.start = mark + MARK.len() as u64;
    }
    Ok(place.start == place.end)
}

/// Whether the file is an MP4 whose start is lost or destroyed: its tables lead at least up to where they stand themselves, or to the end of the sound behind them. In a whole MP4 behind something else, such as the video in a photo, they do not.
pub(crate) fn has_ending(input: &mut Input<'_>) -> Result<bool> {
    const SEARCH_BYTES: u64 = 1 << 22;
    let size = input.size();
    let Some(movie) = find_movie(input, size.saturating_sub(SEARCH_BYTES)..size)? else {
        return Ok(false);
    };
    let parts = boxes::all(input, movie.start..size)?;
    let parts = without_texts(input, parts)?;
    if parts
        .last()
        .is_none_or(|last| last.missing > 0 || last.body.end != size)
    {
        return Ok(false);
    }
    // The sound may also be behind its tables.
    let media = parts.iter().rfind(|part| part.kind == *b"mdat");
    let end = media.map_or(movie.start, |media| media.body.end);
    match movie::read_tracks(input, &movie.body, false) {
        Ok(sounds) => Ok(sounds.iter().any(|sound| sound.table.reach() >= end)),
        Err(error)
            if error.is_damage() || matches!(error.kind(), ErrorKind::Unsupported | ErrorKind::LimitExceeded) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

impl Remains {
    /// Whether the sound goes up to the description, and what stood in front of it is gone.
    pub(crate) fn has_lost_start(&self) -> bool {
        self.declared_end.is_none()
            && self.file_type.is_none()
            && self.movie.as_ref().is_some_and(|movie| movie.start > self.region.end)
    }

    pub(crate) fn read(input: &mut Input<'_>, start: u64) -> Result<Self> {
        let size = input.size();
        let is_whole = |part: &&BoxPlace| part.missing == 0;
        let boxes::Top {
            boxes: mut parts,
            mut broken,
        } = boxes::top(input, start..size)?;
        let mut movie = parts.iter().filter(is_whole).find(|part| part.kind == *MOVIE).cloned();
        if movie.is_none() {
            movie = find_movie(input, start..size)?;
        }
        let is_usable = match &movie {
            Some(movie) => has_tracks(input, movie)?,
            None => false,
        };
        if !is_usable && let Some(found) = find_tracks(input, start..size)? {
            // Everything behind the broken box was counted from its wrong end.
            parts.retain(|part| part.missing == 0 && part.body.end <= found.start);
            let behind = boxes::top(input, found.body.end..size)?;
            parts.extend(behind.boxes);
            broken = behind.broken;
            movie = Some(found);
        }
        let mut parts = without_texts(input, parts)?;
        let file_type = parts.first().filter(|part| part.kind == *b"ftyp").filter(is_whole);
        let is_quicktime = match file_type {
            Some(kind) => kind.read(input, "the type of the file")?.array()? == *b"qt  ",
            None => true,
        };
        let file_type = file_type.map(|part| part.start..part.body.end);
        let mut shifts = Vec::from([0]);
        shifts.extend(
            parts
                .array_windows()
                .map(|[before, next]| next.moved - before.moved)
                .filter(|&shift| shift != 0),
        );
        if broken.is_empty() {
            shifts.clear();
        }
        if file_type.is_none() && !parts.iter().any(|part| part.kind == *b"mdat") {
            // The boxes are no boxes.
            parts.clear();
        }
        let media = || parts.iter().filter(|part| part.kind == *b"mdat");
        let first = media().next().map(|part| part.body.start);
        let first = first.unwrap_or_else(|| file_type.as_ref().map_or(start, |place| place.end));
        let last = media().next_back().map_or(size, |part| part.body.end);
        // The last fragment may be the one that is not described.
        let is_last_broken = broken.last().is_some_and(|&place| place >= last);
        let last = if is_last_broken { size } else { last };
        // The body of the sound takes everything behind it when bytes are missing.
        let end = movie
            .as_ref()
            .map_or(last, |movie| if movie.start > first { movie.start } else { last });
        let has_fragments = parts.iter().any(|part| part.kind == *b"moof");
        let has_header = match &movie {
            Some(movie) => boxes::find(input, &movie.body, &[*b"mvhd"])?.is_some(),
            None => false,
        };
        let mut remains = Self {
            file_type,
            movie: movie.map(|movie| movie.body),
            region: first..end.max(first),
            declared_end: media()
                .next_back()
                .map(|part| part.body.end.saturating_add(part.missing)),
            sounds: Vec::new(),
            tracks: 0,
            shifts,
            has_fragments,
            has_lengths: has_header && !has_fragments,
        };
        if let Some(movie) = &remains.movie {
            match read_sounds(input, movie, &parts, is_quicktime) {
                Ok(sounds) => {
                    remains.sounds = sounds;
                    // Sound whose own description is gone.
                    let first_broken = broken.first().copied().filter(|&place| place >= movie.end);
                    remains.region.start = first_broken.map_or(first, |place| place.min(first));
                }
                Err(error) if error.is_damage() => {}
                Err(error) => return Err(error),
            }
            let tracks = boxes::all(input, movie.clone())?;
            remains.tracks = tracks.iter().filter(|part| part.kind == *b"trak").count();
        }
        Ok(remains)
    }
}

fn read_sounds(
    input: &mut Input<'_>,
    movie: &Range<u64>,
    parts: &[BoxPlace],
    is_quicktime: bool,
) -> Result<Vec<SoundTrack>> {
    let mut sounds = movie::read_tracks(input, movie, is_quicktime)?;
    let fragments: Vec<_> = parts.iter().filter(|part| part.kind == *b"moof").cloned().collect();
    fragments::read(input, movie, &fragments, &mut sounds)?;
    for sound in &mut sounds {
        sound.correct_edit(!fragments.is_empty());
    }
    if sounds.is_empty() {
        return Err(Error::unsupported("the file has no track of sound"));
    }
    Ok(sounds)
}
