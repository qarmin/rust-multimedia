//! Packets of a video for programs that decode them on their own.

use super::display::{DisplayTimes, next_shown};
use crate::{
    containers::Demuxer,
    error::Result,
    format::ContainerFormat,
    limits::Cancel,
    media::{Packet, Track},
};

/// Packets of one video track in the order of decoding, with the times at which their pictures are shown. A [`Demuxer`]
/// only knows the latter where the container tells them, which AVI, ASF, MXF and bare streams do not: their packets have
/// numbers in the order of decoding. There the streams themselves tell more.
pub struct VideoPackets<'a> {
    demuxer: Box<dyn Demuxer<'a> + Send + 'a>,
    track: u32,
    display: Option<DisplayTimes<'a>>,
    cancel: Cancel,
}

impl<'a> VideoPackets<'a> {
    /// Goes on where the demuxer is. `format` is what [`ContainerFormat::detect`] says about the file.
    pub fn new(
        demuxer: Box<dyn Demuxer<'a> + Send + 'a>,
        track: &Track,
        format: ContainerFormat,
        cancel: &Cancel,
    ) -> Self {
        Self {
            demuxer,
            track: track.id,
            display: DisplayTimes::for_programs(track, format),
            cancel: cancel.clone(),
        }
    }

    /// The next packet, `None` at the end. After an error the next call goes on behind it.
    pub fn next_packet(&mut self) -> Result<Option<Packet<'a>>> {
        next_shown(&mut *self.demuxer, self.track, &mut self.display, &self.cancel)
    }
}
