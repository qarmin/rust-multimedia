//! Files with one track whose packets are all known when the file is opened: `WavPack`, TTA and FLV.

use std::borrow::Cow;

use super::{ContainerFormat, Demuxer};
use crate::{
    error::Result,
    input::Input,
    media::{Packet, Track, Trim},
    problem::Problems,
};

#[derive(Debug, Clone, Copy)]
pub(crate) struct Entry {
    pub(super) offset: u64,
    pub(super) bytes: u32,
    /// In the time base of the track, as the duration.
    pub(super) time: u64,
    pub(super) duration: u32,
}

/// Looks at the bytes of a packet before it is handed out, given its offset.
pub(super) type Verify = fn(&[u8], u64) -> Result<()>;

#[derive(Debug)]
pub(crate) struct ListedDemuxer<'a> {
    pub(super) input: Input<'a>,
    pub(super) format: ContainerFormat,
    pub(crate) tracks: [Track; 1],
    /// In the order of their times.
    pub(super) entries: Vec<Entry>,
    pub(super) verify: Verify,
    pub(super) next: usize,
    pub(super) problems: Problems,
}

#[cfg(all(feature = "repair", any(feature = "flv", feature = "wavpack")))]
impl<'a> ListedDemuxer<'a> {
    pub(crate) const fn input(&mut self) -> &mut Input<'a> {
        &mut self.input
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
            time: Some(entry.time.cast_signed()),
            duration: Some(entry.duration.into()),
            trim: Trim::default(),
            new_track: None,
            data: Cow::Borrowed(data),
        }))
    }

    fn seek(&mut self, _track: u32, time: i64) -> Result<()> {
        let time = u64::try_from(time).unwrap_or(0);
        self.next = self
            .entries
            .partition_point(|entry| entry.time <= time)
            .saturating_sub(1);
        Ok(())
    }

    fn take_problems(&mut self) -> Problems {
        std::mem::take(&mut self.problems)
    }
}
