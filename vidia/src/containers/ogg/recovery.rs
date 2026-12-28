//! Finding the streams of an Ogg file whose beginning is lost.

use super::{
    CAPTURE, OggDemuxer,
    page::{Condition, Page},
};
use crate::{Cancel, Limits, containers::Demuxer, media::Track, search::occurrences};

impl<'a> OggDemuxer<'a> {
    /// Looks for the first streams with video behind a lost beginning.
    pub(crate) fn recover(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Option<Self> {
        let start = occurrences(data, 0, CAPTURE, cancel).find(|&start| {
            Page::parse(data, start).is_ok_and(|page| page.is_first && page.condition(data) == Condition::Whole)
        })?;
        let mut demuxer = Self::starting_at(data, start, limits, cancel).ok()?;
        demuxer.verify_checksums(true);
        let has_video = demuxer.info.tracks.iter().any(|track| Track::video(track).is_some());
        has_video.then_some(demuxer)
    }
}
