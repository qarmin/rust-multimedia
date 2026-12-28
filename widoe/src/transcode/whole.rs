//! Pictures of interlaced videos that were taken in one go, as those of films on DVDs are.

use super::{
    Deinterlacing, Source,
    ahead::{Ahead, knows_pictures},
};
use crate::{
    codecs::scanning::WholeSearch,
    error::Result,
    limits::{Cancel, Limits},
    media::Packet,
};

pub(super) struct WholePictures<'d> {
    ahead: Ahead<'d, bool>,
}

impl<'d> WholePictures<'d> {
    /// `None` when no picture loses its fields or the headers of the pictures do not count.
    pub(super) fn open(
        data: &'d [u8],
        source: &Source,
        deinterlacing: Deinterlacing,
        limits: Limits,
        cancel: &Cancel,
    ) -> Result<Option<Self>> {
        let counts = deinterlacing == Deinterlacing::WhereMarked && source.top_first.is_some();
        let search = WholeSearch::new(&source.track).filter(|_| counts && knows_pictures(data, source));
        let Some(mut search) = search else {
            return Ok(None);
        };
        let read_packet = Box::new(move |packet: &Packet<'_>| vec![search.is_whole(packet)]);
        let ahead = Ahead::open(data, &source.track, read_packet, limits, cancel)?;
        Ok(Some(Self { ahead }))
    }

    /// Goes to the part of the video that begins at this time.
    pub(super) fn begin_at(&mut self, start: i64) -> Result<()> {
        self.ahead.begin_at(start)
    }

    /// Whether the picture at this time is one of them. Times have to rise.
    pub(super) fn has(&mut self, time: i64) -> Result<bool> {
        let told = self.ahead.take_until(time)?.remove(&time).unwrap_or_default();
        Ok(!told.is_empty() && told.iter().all(|&is_whole| is_whole))
    }
}
