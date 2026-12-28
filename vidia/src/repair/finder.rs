//! Telling the pictures of a known track from other data.

use std::ops::Range;

use super::RepairOptions;
use crate::{error::Result, media::Track};

/// Places of whole pictures; one that begins at a `likely` place needs no other proof.
#[cfg_attr(
    not(all(feature = "mp4", any(feature = "h264", feature = "hevc"))),
    expect(
        clippy::unnecessary_wraps,
        reason = "only the search in these streams can be stopped"
    )
)]
pub(super) fn find_pictures(
    track: &Track,
    data: &[u8],
    likely: &[usize],
    options: &RepairOptions,
) -> Result<Vec<Range<usize>>> {
    #[cfg(all(feature = "mp4", any(feature = "h264", feature = "hevc")))]
    if let Some(stream) = super::bare::Stream::new(track) {
        return stream.pictures(data, likely, options);
    }
    #[cfg(all(feature = "mp4", any(feature = "dnxhd", feature = "mjpeg", feature = "prores")))]
    if let Some(video) = track.video() {
        return Ok(super::intra::find(video.codec, data, options));
    }
    let _ = (track, data, likely, options);
    Ok(Vec::new())
}
