//! Native FLAC: metadata blocks, then frames one after the other without any length.

mod demuxer;
mod frames;
mod metadata;
mod search;
#[cfg(feature = "repair")]
mod writer;

pub(crate) use demuxer::FlacDemuxer;
#[cfg(feature = "repair")]
pub(crate) use frames::Numbering;
#[cfg(feature = "repair")]
pub(crate) use writer::FlacWriter;

pub(super) use self::search::find_lost_start;
#[cfg(feature = "repair")]
pub(crate) use self::search::find_stream;
use crate::codecs::flac::FrameHeader;

/// Whether a file starts as FLAC does, with the marker or, as a piece of a stream, with a frame.
pub(super) fn is_start(data: &[u8]) -> bool {
    data.starts_with(&metadata::MARKER) || FrameHeader::parse(data).is_some()
}
