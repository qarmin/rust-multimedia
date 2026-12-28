//! The new video between everything that is copied.

use super::video::Feed;
use crate::{
    containers::{
        Output,
        output::Room,
        rewrite::{BoxedWriter, NewPacket, Writer},
    },
    error::Result,
    media::Track,
};

/// Hands everything on to the writer of the container and puts the new video between it.
pub(super) struct Interleaved<'a, 'w, 'f> {
    pub(super) writer: BoxedWriter<'a>,
    pub(super) feed: &'w mut Feed<'f>,
    pub(super) tracks: Vec<Track>,
    pub(super) room: Room,
}

impl Interleaved<'_, '_, '_> {
    /// Adds the new video up to this time in seconds.
    fn add_video(&mut self, end: f64) -> Result<()> {
        while let Some(packet) = self.feed.next_before(end)? {
            let bytes = packet.data.len();
            self.writer.add(packet)?;
            if let Some(spill) = self.room.hold(bytes)? {
                self.writer.spill(spill)?;
            }
        }
        Ok(())
    }
}

impl<'a> Writer<'a> for Interleaved<'a, '_, '_> {
    fn add(&mut self, packet: NewPacket<'a>) -> Result<()> {
        let track = self.tracks.iter().find(|track| track.id == packet.track);
        if let Some((time, track)) = packet.dts.or(packet.pts).zip(track) {
            let time = track.time_base.seconds(time);
            self.add_video(time)?;
        }
        self.writer.add(packet)
    }

    fn finished_part(&mut self) -> Option<Output<'a>> {
        self.writer.finished_part()
    }

    fn finish(mut self: Box<Self>) -> Result<Output<'a>> {
        self.add_video(f64::INFINITY)?;
        self.writer.finish()
    }
}
