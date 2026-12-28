//! Takes the place of `frames.rs` without the decoder of FLAC. The selection has refused its packets before any of this matters.

use std::borrow::Cow;

use crate::{error::Result, media::Track};

pub(super) enum Renumbering {}

impl Renumbering {
    #[expect(clippy::unnecessary_wraps, reason = "as with the decoder")]
    pub(super) const fn new(_track: &Track) -> Result<Option<Self>> {
        Ok(None)
    }
}

#[cfg(any(feature = "mp4", feature = "matroska", feature = "flv"))]
pub(super) const fn config_of_part(_track: &Track) -> Option<Vec<u8>> {
    None
}

#[expect(clippy::unnecessary_wraps, reason = "as with the decoder")]
pub(super) const fn renumbered<'f>(
    _numbering: &mut Option<Renumbering>,
    frame: Cow<'f, [u8]>,
    _offset: u64,
) -> Result<Cow<'f, [u8]>> {
    Ok(frame)
}
