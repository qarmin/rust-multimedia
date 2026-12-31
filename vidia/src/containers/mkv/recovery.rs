//! Finding the tracks of a Matroska file whose beginning is lost.

use std::mem;

use super::{
    MendedHead, MkvDemuxer,
    element::{Element, id},
    head,
};
use crate::{
    Cancel, Limits,
    error::Result,
    media::{Packet, VideoCodec},
    search::occurrences,
};

/// The search for lost headers gives up after this many places that look like one.
const MAX_CANDIDATES: usize = 1000;
/// Durations of a picture between two of them when one is missing, with room for times that are rounded.
const LEAST_WITH_A_LOSS: f64 = 1.5;

/// Blocks that could not be read since the last key picture.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Gap {
    /// There were some, which may have held a picture.
    pub(super) is_open: bool,
    pub(super) is_last_behind: bool,
    /// A picture has been missed.
    is_certain: bool,
    /// Time of the picture before.
    last: Option<i64>,
}

impl<'a> MkvDemuxer<'a> {
    /// Finds out whether the picture depends on one that is lost, which its decoder does not notice.
    pub(super) fn notice_gap(&mut self, track: usize, packet: &Packet<'_>) {
        self.gap.is_last_behind = false;
        let Some(track) = self.tracks.get(track) else { return };
        let Some(video) = track.info.video() else { return };
        // pictures in the order in which they are shown, one at a time
        let is_plain = matches!(video.codec, VideoCodec::Vp8 | VideoCodec::Vp9);
        let numbers_pictures = matches!(video.codec, VideoCodec::H264 | VideoCodec::Hevc | VideoCodec::Av1);
        let before = mem::replace(&mut self.gap.last, packet.pts);
        if packet.key {
            self.gap = Gap::default();
            self.gap.last = packet.pts;
        }
        if !self.gap.is_open || numbers_pictures {
            return;
        }
        let passed = before.zip(packet.pts).map(|(before, now)| now.saturating_sub(before));
        let passed = passed.map(|ticks| track.info.time_base.seconds(ticks));
        let pictures = passed
            .zip(track.info.nominal_frame_rate)
            .map(|(seconds, rate)| seconds * rate);
        let is_next = is_plain && pictures.is_some_and(|pictures| pictures < LEAST_WITH_A_LOSS);
        // all pictures up to the next key picture may show what is lost
        self.gap.is_last_behind = !is_next || self.gap.is_certain;
        self.gap.is_open = !is_next || self.gap.is_certain;
        self.gap.is_certain = self.gap.is_open;
    }

    /// The bytes in front of the first cluster with corrected fields, `None` when nothing in them could be corrected.
    pub(crate) fn mend_head(data: &[u8], cancel: &Cancel) -> Option<MendedHead> {
        head::mend(data, cancel)
    }

    /// Opens a file with another beginning than its own.
    pub(crate) fn with_mended(data: &'a [u8], head: &'a MendedHead, limits: Limits, cancel: &Cancel) -> Result<Self> {
        Self::with_head(data, &head.bytes, head.first_block, limits, cancel)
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
        let demuxer = Self::with_segment(data, &[], None, segment, limits, cancel).ok()?;
        (!demuxer.tracks.is_empty()).then_some(demuxer)
    }
}
