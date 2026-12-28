//! Files with one track whose packets are all known when the file is opened: `WavPack`, TTA, FLV and AAC in AVI.

use alloc::{borrow::Cow, vec::Vec};

use super::{ContainerFormat, Demuxer, StatedLength};
use crate::{
    error::Result,
    input::Input,
    media::{Packet, Track, Trim},
    problem::Problems,
};

#[derive(Debug, Clone, Copy)]
pub(crate) struct Entry {
    pub(crate) offset: u64,
    pub(crate) bytes: u32,
    /// In the time base of the track, as the duration.
    pub(crate) time: u64,
    pub(crate) duration: u32,
}

/// Looks at the bytes of a packet before it is handed out, given its offset.
pub(super) type Verify = fn(&[u8], u64) -> Result<()>;

#[derive(Debug)]
pub(crate) struct ListedDemuxer<'a> {
    pub(super) input: Input<'a>,
    pub(super) format: ContainerFormat,
    pub(crate) tracks: [Track; 1],
    /// In the order of their times.
    pub(crate) entries: Vec<Entry>,
    /// Samples at the start that are not to be played.
    pub(super) delay: u32,
    pub(super) verify: Verify,
    pub(super) next: usize,
    pub(super) problems: Problems,
    pub(super) stated: StatedLength,
}

#[cfg(all(feature = "repair", any(feature = "flv", feature = "wavpack")))]
impl<'a> ListedDemuxer<'a> {
    pub(crate) const fn input(&mut self) -> &mut Input<'a> {
        &mut self.input
    }
}

#[cfg(all(feature = "aac", feature = "avi"))]
impl super::correction::SetOutput for ListedDemuxer<'_> {
    fn set_output(&mut self, _index: usize, sample_rate: u32, channels: crate::samples::Channels) {
        let [track] = &mut self.tracks;
        (track.sample_rate, track.channels) = (sample_rate, channels);
        let ticks = self
            .entries
            .last()
            .map_or(0, |last| last.time + u64::from(last.duration));
        let ticks = i64::try_from(ticks).unwrap_or(i64::MAX);
        track.samples = Some(track.time_base.to_samples(ticks, sample_rate).unsigned_abs());
    }
}

impl Demuxer for ListedDemuxer<'_> {
    fn format(&self) -> ContainerFormat {
        self.format
    }

    fn source_size(&self) -> u64 {
        self.input.size()
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        let Some(&entry) = self.entries.get(self.next) else {
            return Ok(None);
        };
        self.next += 1;
        let data = self.input.exactly(entry.offset, entry.bytes as usize, "a packet")?;
        (self.verify)(data, entry.offset)?;
        Ok(Some(Packet {
            track: self.tracks[0].id,
            offset: entry.offset,
            time: Some(entry.time.cast_signed().saturating_sub(self.delay.into())),
            duration: Some(entry.duration.into()),
            trim: Trim::default(),
            new_track: None,
            data: Cow::Borrowed(data),
        }))
    }

    fn seek(&mut self, _track: u32, time: i64) -> Result<()> {
        let time = u64::try_from(time.saturating_add(self.delay.into())).unwrap_or(0);
        self.next = self
            .entries
            .partition_point(|entry| entry.time <= time)
            .saturating_sub(1);
        Ok(())
    }

    fn stated_length(&self) -> StatedLength {
        self.stated
    }

    fn take_problems(&mut self) -> Problems {
        core::mem::take(&mut self.problems)
    }
}
