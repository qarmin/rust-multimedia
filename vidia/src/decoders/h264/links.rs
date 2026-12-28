//! What pictures are predicted from, found by a decoder that leaves out all of them.

use std::borrow::Cow;

use crate::decoders::{
    common::{
        error::Result,
        limits::Limits,
        links::{Follower, Links, PacketNumbers},
        media::Packet,
    },
    h264::H264Decoder,
};

/// Follows the references of an H.264 stream. A packet counts as one frame.
pub struct H264Follower {
    decoder: H264Decoder,
    numbers: PacketNumbers,
}

impl H264Follower {
    /// `config` is the same as for the decoder.
    pub fn new(config: &[u8], limits: Limits) -> Result<Self> {
        let mut decoder = H264Decoder::new(config, limits)?;
        decoder.leave_out(true);
        Ok(Self {
            decoder,
            numbers: PacketNumbers::default(),
        })
    }
}

impl Follower for H264Follower {
    fn configure(&mut self, config: &[u8]) {
        // the packets tell when it does not fit
        let _ = self.decoder.configure(config);
    }

    fn follow(&mut self, packet: &[u8]) -> Option<Vec<Links>> {
        // slices or a field may come with the next packet, and then both have to be decoded
        let continues = self.awaits_more();
        let result = self.decoder.send_units(&Packet {
            track: 0,
            offset: 0,
            pts: None,
            dts: None,
            key: false,
            new_config: None,
            data: Cow::Borrowed(packet),
        });
        let pictures = self.decoder.decoder.take_links();
        let is_whole = !continues && !self.awaits_more();
        // the decoder makes no picture of a packet either when none is found here
        let is_known = result.is_ok() || pictures.is_empty();
        (is_known && is_whole).then(|| self.numbers.add(&pictures))
    }

    fn awaits_more(&self) -> bool {
        !self.decoder.decoder.is_between_frames()
    }

    fn stored(&self) -> Links {
        let samples = self.numbers.of(self.decoder.decoder.references());
        Links { samples, state: None }
    }
}
