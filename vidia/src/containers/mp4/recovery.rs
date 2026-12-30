//! Finding a lost movie box.

use super::{
    Mp4Demuxer,
    boxes::{Boxes, HEADER, Mp4Box, kind},
    fragments,
    tree::{self, MendedMovie},
};
use crate::{Cancel, Limits, error::Result, search::occurrences};

/// The search for a lost `moov` gives up after this many places that look like one.
const MAX_CANDIDATES: usize = 1000;
/// The movie box at a place where only its content is known to be right.
fn movie_at(data: &[u8], start: usize) -> Option<Mp4Box<'_>> {
    let has_tracks = |found: &Mp4Box<'_>| found.child(kind::TRAK).is_some();
    let rest = data.get(start..)?;
    let as_written = Boxes::new(rest, start as u64).next().and_then(Result::ok);
    as_written.filter(has_tracks).or_else(|| {
        let whole = Mp4Box {
            kind: kind::MOOV,
            offset: start as u64,
            payload_offset: (start + HEADER) as u64,
            payload: rest.get(HEADER..)?,
            overruns: false,
        };
        has_tracks(&whole).then_some(whole)
    })
}

impl<'a> Mp4Demuxer<'a> {
    /// The movie box of the file with corrected fields, `None` when nothing in it could be corrected.
    pub(crate) fn mend_movie(data: &[u8], cancel: &Cancel) -> Option<MendedMovie> {
        let in_place = Boxes::new(data, 0)
            .map_while(Result::ok)
            .find(|found| found.kind == kind::MOOV);
        if let Some(found) = in_place {
            return tree::mend(data, &found);
        }
        let names = occurrences(data, 0, &kind::MOOV, cancel).filter_map(|name| name.checked_sub(4));
        names
            .take(MAX_CANDIDATES)
            .filter_map(|start| movie_at(data, start))
            .find_map(|found| tree::mend(data, &found))
    }

    /// Opens a file with another movie box than its own.
    pub(crate) fn with_mended(data: &'a [u8], movie: &'a MendedMovie, limits: Limits, cancel: &Cancel) -> Result<Self> {
        let moov = movie.as_box();
        let fragments = moov
            .child(kind::MVEX)
            .map(|_| fragments::find(data, 0, cancel))
            .unwrap_or_default();
        Self::with_movie(data, &moov, &fragments, limits, cancel)
    }

    /// Finds a movie box anywhere in the file, for files whose first boxes are damaged or whose movie box is hidden
    /// in the media data.
    pub(crate) fn recover(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Option<Self> {
        let by_name = occurrences(data, 0, &kind::MOOV, cancel).filter_map(|name| name.checked_sub(4));
        // the movie header is the first box inside, so it tells the place when the name itself is damaged
        let by_header = occurrences(data, 0, &kind::MVHD, cancel).filter_map(|name| name.checked_sub(4 + HEADER));
        by_name
            .chain(by_header)
            .take(MAX_CANDIDATES)
            .filter_map(|start| {
                let found = movie_at(data, start)?;
                let fragments = found
                    .child(kind::MVEX)
                    .map(|_| fragments::find(data, 0, cancel))
                    .unwrap_or_default();
                Self::with_movie(data, &found, &fragments, limits, cancel).ok()
            })
            .find(|demuxer| {
                demuxer.tracks.iter().any(|track| track.table.is_some())
                    || demuxer.runs.iter().any(|runs| runs.samples > 0)
            })
    }
}
