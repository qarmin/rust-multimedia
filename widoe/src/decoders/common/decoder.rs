use crate::decoders::common::{
    error::{Error, Result},
    links::Need,
    media::{Frame, Packet},
};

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
}
