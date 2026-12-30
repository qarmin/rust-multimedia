//! Finding the tracks of a Matroska file whose beginning is lost.

use super::{
    MendedHead, MkvDemuxer,
    element::{Element, id},
    head,
};
use crate::{Cancel, Limits, error::Result, search::occurrences};

/// The search for lost headers gives up after this many places that look like one.
const MAX_CANDIDATES: usize = 1000;

impl<'a> MkvDemuxer<'a> {
    /// The bytes in front of the first cluster with corrected fields, `None` when nothing in them could be corrected.
    pub(crate) fn mend_head(data: &[u8], cancel: &Cancel) -> Option<MendedHead> {
        head::mend(data, cancel)
    }

    /// Opens a file with another beginning than its own.
    pub(crate) fn with_mended(data: &'a [u8], head: &'a MendedHead, limits: Limits, cancel: &Cancel) -> Result<Self> {
        Self::with_head(data, &head.bytes, limits, cancel)
    }

    /// Finds the description of the tracks anywhere in the file, for files whose beginning is damaged.
    pub(crate) fn recover(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Option<Self> {
        let first_of = |wanted: u32, inner: u32| {
            occurrences(data, 0, &wanted.to_be_bytes(), cancel)
                .take(MAX_CANDIDATES)
                .find(|&offset| Element::read(data, offset).is_ok_and(|found| found.child(data, inner).is_some()))
        };
        let tracks = first_of(id::TRACKS, id::TRACK_ENTRY)?;
        let info = first_of(id::INFO, id::TIMESTAMP_SCALE).filter(|&info| info < tracks);
        let segment = Element {
            id: id::SEGMENT,
            offset: 0,
            start: info.unwrap_or(tracks),
            end: None,
        };
        let demuxer = Self::with_segment(data, &[], segment, limits, cancel).ok()?;
        (!demuxer.tracks.is_empty()).then_some(demuxer)
    }
}
