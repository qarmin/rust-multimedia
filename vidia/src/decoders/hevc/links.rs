//! What pictures are predicted from, found by a decoder that leaves out all of them.

use std::borrow::Cow;

use crate::decoders::{
    common::{
        error::Result,
        limits::Limits,
        links::{Follower, Links, PacketNumbers},
        media::Packet,
    },
    hevc::HevcDecoder,
};

/// Follows the references of an HEVC stream. A packet counts as one frame.
pub struct HevcFollower {
    decoder: HevcDecoder,
    numbers: PacketNumbers,
}

impl HevcFollower {
    /// `config` is the same as for the decoder.
    pub fn new(config: &[u8], limits: Limits) -> Result<Self> {
        let mut decoder = HevcDecoder::new(config, limits)?;
        decoder.leave_out(true);
        Ok(Self {
            decoder,
            numbers: PacketNumbers::default(),
        })
    }
}

impl Follower for HevcFollower {
    fn configure(&mut self, config: &[u8]) {
        // the packets tell when it does not fit
        let _ = self.decoder.configure(config);
    }

    fn follow(&mut self, packet: &[u8]) -> Option<Vec<Links>> {
        let result = self.decoder.send_units(&Packet {
            track: 0,
            offset: 0,
            pts: None,
            dts: None,
            key: false,
            new_config: None,
            data: Cow::Borrowed(packet),
        });
        let pictures = self.decoder.stream.take_links();
        // the decoder makes no picture of a packet either when none is found here
        let is_known = result.is_ok() || pictures.is_empty();
        is_known.then(|| self.numbers.add(&pictures))
    }

    fn may_part(&self) -> bool {
        self.decoder.stream.may_part()
    }

    fn stored(&self) -> Links {
        let samples = self.numbers.of(self.decoder.stream.references());
        Links { samples, state: None }
    }
}
