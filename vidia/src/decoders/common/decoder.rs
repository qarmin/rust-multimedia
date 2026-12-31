use crate::decoders::common::{
    error::{Error, Result},
    links::Need,
    media::{Frame, Packet},
};

/// What the lost part of a picture is filled with. Pictures that come out the same with both do not depend on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shade {
    /// The smallest samples, and nothing moves.
    Dark,
    /// The largest samples, and everything moves far.
    Bright,
}

/// A packet with a picture that has the same place as the original one and the part of it that can be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandIn {
    pub data: Vec<u8>,
    /// Numbers of the slices that only repeat the pictures around them.
    pub empty: Vec<usize>,
    /// Otherwise nothing was wrong inside of it, so that none of it is trusted.
    pub has_fault: bool,
}

pub trait VideoDecoder {
    /// Decodes one packet, which holds one whole access unit. An error describes this packet only; the decoder stays
    /// usable for the next one, and may still deliver a picture that was partly decoded.
    fn send(&mut self, packet: &Packet<'_>) -> Result<()>;

    /// Like [`send`](Self::send) for a packet of whose frames, in the order of [`Follower`](crate::decoders::common::links::Follower), only
    /// so much is needed. Frames that are not needed whole may come out all the same, or not at all.
    fn send_needed(&mut self, packet: &Packet<'_>, _needs: &[Need]) -> Result<()> {
        self.send(packet)
    }

    /// Next finished frame in display order.
    fn receive(&mut self) -> Option<Frame>;

    /// Drops the next finished frame, for those who only want to know whether there is one and what went wrong.
    fn skip(&mut self) -> bool {
        self.receive().is_some()
    }

    /// From now on only errors and the count of pictures matter: [`skip`](Self::skip) takes the place of
    /// [`receive`](Self::receive), which has nothing to hand out. Decoders whose errors do not depend on samples can leave
    /// those out; the others ignore it. It has to be called before the first packet.
    fn only_check(&mut self) {}

    /// Signals the end of the stream, after which [`receive`](Self::receive) hands out the delayed frames.
    fn flush(&mut self) -> Result<()>;

    /// What else was wrong besides the error that the last [`send`](Self::send) or [`flush`](Self::flush) returned, one
    /// after the other: several pictures that end at once on their threads, or several faults of a packet. The next
    /// packet makes the decoder forget what nobody asked for.
    fn next_error(&mut self) -> Option<Error> {
        None
    }

    /// How many threads may be used, one unless this is called. Some decoders split pictures; those of H.264 and HEVC
    /// decode several pictures side by side, and then frames come later, as do errors, which name a later packet. The
    /// frames are the same for any number. Decoders that can do neither ignore it.
    fn set_threads(&mut self, _count: usize) {}

    /// What takes the place of this damaged packet, as others need its picture. `None` for pictures that are predicted from
    /// nothing, for those whose headers cannot be read, and for codecs where this does not exist.
    fn stand_in(&mut self, _packet: &Packet<'_>) -> Option<StandIn> {
        None
    }

    /// Fills these slices of the next packet instead of predicting them. Only decoders with [`stand_in`](Self::stand_in) do it.
    fn shade_next(&mut self, _shade: Shade, _slices: &[usize]) {}
}
