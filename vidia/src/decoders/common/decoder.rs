use crate::decoders::common::{
    error::{Error, Result},
    links::Need,
    media::{Frame, Packet},
    searches::Searches,
};

/// What the lost part of a picture is filled with. Pictures that come out the same with both do not depend on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shade {
    /// The smallest samples, and nothing moves.
    Dark,
    /// The largest samples, and everything moves far.
    Bright,
}

impl Shade {
    #[cfg(any(feature = "h264", feature = "hevc", feature = "mpeg2", feature = "mpeg4"))]
    pub(crate) const fn sample(self, bit_depth: u32) -> i32 {
        match self {
            Self::Dark => 0,
            Self::Bright => (1 << bit_depth) - 1,
        }
    }
}

/// What a sample is that nothing tells: grey, unless somebody wants to know which ones these are.
#[cfg(any(feature = "h264", feature = "hevc"))]
pub(crate) const fn unknown_sample(shade: Option<Shade>, bit_depth: u32) -> i32 {
    match shade {
        Some(shade) => shade.sample(bit_depth),
        None => 1 << (bit_depth - 1),
    }
}

/// A packet with a picture that has the same place as the original one and the part of it that can be read.
#[derive(Debug, Clone, PartialEq)]
pub struct StandIn {
    pub data: Vec<u8>,
    /// Numbers of the slices that only repeat the pictures around them, for VP8 the first macroblock that does.
    pub empty: Vec<usize>,
    /// Otherwise nothing was wrong inside of it, so that none of it is trusted.
    pub has_fault: bool,
    /// Share of the picture that neither its data nor another picture tells. Something plain is there.
    pub unknown: f64,
}

/// Whether the pictures that a picture is predicted from are there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum References {
    Present,
    /// Some are not. The same packet that takes the nearest ones for them.
    Replaced(Vec<u8>),
    /// There is nothing to take in their place.
    Missing,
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

    /// What takes the place of this damaged packet, as others need its picture. `None` for those whose headers cannot be read, and
    /// for codecs where this does not exist, for H.264 also for pictures that are predicted from nothing.
    fn stand_in(&mut self, _packet: &Packet<'_>) -> Option<StandIn> {
        None
    }

    /// Takes part in searches for wrong bits that other decoders began, which [`stand_in`](Self::stand_in) does.
    fn share_searches(&mut self, _searches: &Searches) {}

    /// Share of the last picture that neither its data nor an earlier picture tells, where lost parts were left out of it by
    /// [`stand_in`](Self::stand_in). Only decoders that [only check](Self::only_check) know it, and of those only those of VP8 and VP9.
    fn unknown_share(&self) -> Option<f64> {
        None
    }

    /// The same packet with a picture that is decoded, as others need it, but not shown. `None` where that changes how the next ones are read.
    fn hidden(&self, _data: &[u8]) -> Option<Vec<u8>> {
        None
    }

    /// Whether the packet can come next. Other decoders of HEVC refuse a picture that lacks a reference, and then all that need
    /// it. Decoders of other codecs do not tell.
    fn references(&mut self, _packet: &Packet<'_>) -> References {
        References::Present
    }

    /// Fills these slices of the next packet instead of predicting them. Only decoders with [`stand_in`](Self::stand_in) do it.
    fn shade_next(&mut self, _shade: Shade, _slices: &[usize]) {}

    /// From now on samples that damage took away, and that other decoders do not take from an earlier picture either, are filled
    /// with this shade. What differs between two shades is not known. Only H.264, MPEG-1, MPEG-2, MPEG-4
    /// and H.263 do it. Every picture keeps the time of its own packet then, and nothing is trusted that was read up to a fault
    /// where others can go on behind it.
    fn shade_unknown(&mut self, _shade: Shade) {}
}
