//! What the packets of the old video tell about its pictures, read a second time and a little ahead of the decoder.

use std::collections::BTreeMap;

use super::Source;
use crate::{
    containers::{self, Demuxer},
    error::{Error, Result},
    format::ContainerFormat,
    limits::{Cancel, Limits},
    media::{Packet, Track},
    video_reader::display::{DisplayTimes, next_shown},
};

/// No codec shows more pictures later than those that come behind them.
const MOST_REORDERED: usize = 16;

/// What a packet tells. It gets every packet of the track, as they may change the settings of the codec.
type ReadPacket<'d, T> = Box<dyn FnMut(&Packet<'_>) -> Vec<T> + Send + 'd>;

/// Whether it is known when the pictures of the packets are shown.
pub(super) fn knows_pictures(data: &[u8], source: &Source) -> bool {
    !source.has_decoding_times || display_times(data, &source.track).is_some()
}

fn display_times<'d>(data: &[u8], track: &Track) -> Option<DisplayTimes<'d>> {
    DisplayTimes::for_programs(track, ContainerFormat::detect(data)?)
}

/// Only of use when [`knows_pictures`] says so.
pub(super) struct Ahead<'d, T> {
    demuxer: Box<dyn Demuxer<'d> + Send + 'd>,
    track: u32,
    /// For containers that do not tell when pictures are shown.
    display: Option<DisplayTimes<'d>>,
    cancel: Cancel,
    read_packet: ReadPacket<'d, T>,
    /// By the time of the picture, also the empty ones.
    waiting: BTreeMap<i64, Vec<T>>,
    /// Where the part begins that is wanted.
    start: i64,
    is_over: bool,
}

impl<'d, T> Ahead<'d, T> {
    pub(super) fn open(
        data: &'d [u8],
        track: &Track,
        read_packet: ReadPacket<'d, T>,
        limits: Limits,
        cancel: &Cancel,
    ) -> Result<Self> {
        Ok(Self {
            demuxer: containers::open(data, limits, cancel)?,
            track: track.id,
            display: display_times(data, track),
            cancel: cancel.clone(),
            read_packet,
            waiting: BTreeMap::new(),
            start: i64::MIN,
            is_over: false,
        })
    }

    /// Goes to the part of the video that begins at this time.
    pub(super) fn begin_at(&mut self, start: i64) -> Result<()> {
        self.waiting.clear();
        if let Some(display) = &mut self.display {
            display.clear();
        }
        self.start = start;
        self.is_over = match self.demuxer.seek(self.track, start) {
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            sought => sought.is_err(),
        };
        Ok(())
    }

    /// What is told about the pictures up to this time that were not asked for yet, by their times.
    pub(super) fn take_until(&mut self, time: i64) -> Result<BTreeMap<i64, Vec<T>>> {
        while !self.is_over && self.waiting.range(time..).skip(1).count() <= MOST_REORDERED {
            self.read()?;
        }
        let later = self.waiting.split_off(&time.saturating_add(1));
        Ok(std::mem::replace(&mut self.waiting, later))
    }

    fn read(&mut self) -> Result<()> {
        match next_shown(&mut *self.demuxer, self.track, &mut self.display, &self.cancel) {
            Ok(Some(packet)) => {
                // AVI fills the time between pictures with them
                if packet.data.is_empty() {
                    return Ok(());
                }
                let told = (self.read_packet)(&packet);
                // without a time it is the second field of the picture before, or nobody knows where it belongs
                if let Some(time) = packet.pts.filter(|&time| time >= self.start) {
                    self.waiting.entry(time).or_default().extend(told);
                }
            }
            Ok(None) => self.is_over = true,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            // the decoder tells of damage
            Err(_) => {}
        }
        Ok(())
    }
}
