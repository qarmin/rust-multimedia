//! What can still be read of a file whose boxes or tables are wrong.

use std::ops::Range;

use memchr::memmem;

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
/// Bytes of the size in front of the name of a box.
const SIZE_BYTES: u64 = 4;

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
}

/// A whole `moov` in a part of the file.
fn find_movie(input: &mut Input<'_>, place: Range<u64>) -> Result<Option<BoxPlace>> {
    const PIECE_BYTES: usize = 1 << 16;
    let finder = memmem::Finder::new(MOVIE);
    let size = input.size();
    let mut start = place.start;
    while start < place.end {
        let len = usize::try_from(place.end - start)
            .unwrap_or(usize::MAX)
            .min(PIECE_BYTES);
        let data = input.up_to(start, len)?;
        let read = data.len();
        let names: Vec<_> = finder.find_iter(data).map(|at| start + at as u64).collect();
        for name in names {
            let Some(offset) = name.checked_sub(SIZE_BYTES).filter(|&offset| offset >= place.start) else {
                continue;
            };
            let found = match boxes::first(input, offset..size) {
                Err(error) if error.is_damage() => None,
                found => found?,
            };
            if let Some(found) = found
                && found.missing == 0
                && boxes::find(input, &found.body, &[*b"mvhd"])?.is_some()
            {
                return Ok(Some(found));
            }
        }
        if read < len || read <= MOVIE.len() {
            break;
        }
        // A name may lie across two pieces.
        start += (read - MOVIE.len() + 1) as u64;
    }
    Ok(None)
}

/// Whether the file is the end of an MP4 whose start is lost: its tables lead further than where they stand themselves, or than the sound behind them. In a whole MP4 behind something else, such as the video in a photo, they do not.
pub(crate) fn has_ending(input: &mut Input<'_>) -> Result<bool> {
    const SEARCH_BYTES: u64 = 1 << 22;
    let size = input.size();
    let Some(movie) = find_movie(input, size.saturating_sub(SEARCH_BYTES)..size)? else {
        return Ok(false);
    };
    let parts = boxes::all(input, movie.start..size)?;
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
        Ok(sounds) => Ok(sounds.iter().any(|sound| sound.table.reach() > end)),
        Err(error)
            if error.is_damage() || matches!(error.kind(), ErrorKind::Unsupported | ErrorKind::LimitExceeded) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

impl Remains {
    pub(crate) fn read(input: &mut Input<'_>, start: u64) -> Result<Self> {
        let size = input.size();
        let mut parts = boxes::all(input, start..size)?;
        let is_whole = |part: &&BoxPlace| part.missing == 0;
        let file_type = parts.first().filter(|part| part.kind == *b"ftyp").filter(is_whole);
        let is_quicktime = match file_type {
            Some(kind) => kind.read(input, "the type of the file")?.array()? == *b"qt  ",
            None => true,
        };
        let file_type = file_type.map(|part| part.start..part.body.end);
        if file_type.is_none() && !parts.iter().any(|part| part.kind == *b"mdat") {
            // The boxes are no boxes.
            parts.clear();
        }
        let movie = parts.iter().filter(is_whole).find(|part| part.kind == *MOVIE).cloned();
        let movie = match movie {
            Some(movie) => Some(movie),
            None => find_movie(input, start..size)?,
        };
        let media = || parts.iter().filter(|part| part.kind == *b"mdat");
        let first = media().next().map(|part| part.body.start);
        let first = first.unwrap_or_else(|| file_type.as_ref().map_or(start, |place| place.end));
        let last = media().next_back().map_or(size, |part| part.body.end);
        // The body of the sound takes everything behind it when bytes are missing.
        let end = movie
            .as_ref()
            .map_or(last, |movie| if movie.start > first { movie.start } else { last });
        let mut remains = Self {
            file_type,
            movie: movie.map(|movie| movie.body),
            region: first..end.max(first),
            declared_end: media()
                .next_back()
                .map(|part| part.body.end.saturating_add(part.missing)),
            sounds: Vec::new(),
            tracks: 0,
            has_fragments: parts.iter().any(|part| part.kind == *b"moof"),
        };
        if let Some(movie) = &remains.movie {
            match read_sounds(input, movie, &parts, is_quicktime) {
                Ok(sounds) => remains.sounds = sounds,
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
    if sounds.is_empty() {
        return Err(Error::unsupported("the file has no track of sound"));
    }
    Ok(sounds)
}
