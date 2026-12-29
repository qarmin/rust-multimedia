//! FLV from a source that only goes forward, as servers send it live: its tags are read a few at a time.

use alloc::{boxed::Box, vec::Vec};

use super::{
    Clock, HEADER_BYTES, MEASURED, MOST_PCM_BYTES, Role, SIZE_BYTES, TAG_HEADER_BYTES, cut, tell_durations, usual_step,
    walk::Walk,
};
use crate::{
    containers::{
        ContainerFormat, Demuxer, StatedLength,
        listed::{Entry, ListedDemuxer},
    },
    error::{Error, Result},
    input::Input,
    media::{Codec, Packet, Track},
    problem::Problems,
};

const READ_TAGS: usize = 16;
/// Sound has to begin within so many tags; there may be pictures in front of it.
const MOST_START_TAGS: usize = 1 << 12;
/// Packets that a seek can go back to, half of which stay when there are too many. Their bytes are mostly gone before.
const MOST_ENTRIES: usize = 1 << 14;

/// Reads the tags and gives their packets a place and a time in milliseconds.
struct Tags {
    walk: Walk,
    /// Of the next tag.
    offset: u64,
    /// Time of the first packet.
    first: Option<i64>,
    last: u64,
    has_ended: bool,
}

impl Tags {
    fn read(&mut self, input: &mut Input<'_>, entries: &mut Vec<Entry>) -> Result<()> {
        // An error is the end, because the state of the walk is lost with it.
        let has_ended = core::mem::replace(&mut self.has_ended, true);
        if has_ended {
            return Ok(());
        }
        self.walk = core::mem::take(&mut self.walk).go_on(input, self.offset, READ_TAGS)?;
        let is_stuck = self.walk.tags.is_empty() && self.walk.next == self.offset;
        // The walk gives up behind much damage, and then goes to the end, which is not known.
        self.has_ended = is_stuck || self.walk.next == u64::MAX;
        self.offset = self.walk.next;
        for tag in self.walk.tags.drain(..).filter(|tag| tag.role == Role::Packet) {
            if let Some(time) = tag.time.map(i64::from) {
                let first = *self.first.get_or_insert(time);
                self.last = u64::try_from(time - first).unwrap_or(0);
            }
            entries.push(Entry {
                offset: tag.offset + TAG_HEADER_BYTES as u64 + u64::from(tag.packet.start),
                bytes: tag.packet.bytes,
                time: self.last,
                duration: 0,
            });
        }
        Ok(())
    }
}

struct LiveDemuxer<'a> {
    /// The packets so far.
    list: ListedDemuxer<'a>,
    tags: Tags,
    clock: Clock,
    /// Of the first packet.
    start: Vec<u8>,
    has_forgotten: bool,
}

impl LiveDemuxer<'_> {
    /// Adds packets whose times count milliseconds.
    fn add(&mut self, mut entries: Vec<Entry>) -> Result<()> {
        let [track] = &self.list.tracks;
        if matches!(track.codec, Codec::Pcm(_)) && entries.iter().any(|entry| entry.bytes > MOST_PCM_BYTES) {
            entries = entries.into_iter().flat_map(cut).collect();
        }
        #[cfg(feature = "mp3")]
        if track.codec == Codec::Mp3 {
            entries = super::frames::split(&mut self.list.input, &self.start, entries)?;
        }
        if let Some(codec) = self.tags.walk.sound.and_then(|sound| sound.new_codec) {
            tell_durations(&mut self.list.input, codec, &mut entries)?;
        }
        for entry in &mut entries {
            self.clock.place(track, &self.start, entry);
        }
        self.list.entries.append(&mut entries);
        if self.list.entries.len() > MOST_ENTRIES {
            let unneeded = self.list.next.min(MOST_ENTRIES / 2);
            self.list.entries.drain(..unneeded);
            self.list.next -= unneeded;
            self.has_forgotten |= unneeded > 0;
        }
        Ok(())
    }

    /// Reads some tags, `false` at the end.
    fn read_more(&mut self) -> Result<bool> {
        let mut entries = Vec::new();
        self.tags.read(&mut self.list.input, &mut entries)?;
        self.list.problems.append(&mut self.tags.walk.problems);
        self.add(entries)?;
        Ok(!self.tags.has_ended)
    }
}

impl Demuxer for LiveDemuxer<'_> {
    fn format(&self) -> ContainerFormat {
        self.list.format()
    }

    fn source_size(&self) -> u64 {
        self.list.source_size()
    }

    fn tracks(&self) -> &[Track] {
        self.list.tracks()
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        while self.list.next >= self.list.entries.len() {
            if !self.read_more()? {
                break;
            }
        }
        self.list.next_packet()
    }

    fn seek(&mut self, track: u32, time: i64) -> Result<()> {
        let target = u64::try_from(time.saturating_add(self.list.delay.into())).unwrap_or(0);
        while self.clock.total <= target {
            // What is passed over does not have to stay.
            self.list.next = self.list.entries.len().saturating_sub(1);
            if !self.read_more()? {
                break;
            }
        }
        if self.has_forgotten && self.list.entries.first().is_some_and(|first| first.time > target) {
            return Err(Error::unsupported(
                "going back in a stream that can only be read forward",
            ));
        }
        self.list.seek(track, time)
    }

    fn take_problems(&mut self) -> Problems {
        self.list.take_problems()
    }
}

/// Opens the first track of sound, whose packets have to be described in front of it.
pub(super) fn open(mut input: Input<'_>, start: u64) -> Result<Box<dyn Demuxer + '_>> {
    let mut tags = Tags {
        walk: Walk::default(),
        offset: start + (HEADER_BYTES + SIZE_BYTES) as u64,
        first: None,
        last: 0,
        has_ended: false,
    };
    let mut entries = Vec::new();
    let mut read_tags = 0;
    while entries.len() < MEASURED && read_tags < MOST_START_TAGS && !tags.has_ended {
        tags.read(&mut input, &mut entries)?;
        read_tags += READ_TAGS;
    }
    let sound = tags.walk.sound.filter(|_| !entries.is_empty());
    let sound = sound.ok_or_else(|| Error::unsupported("FLV without sound"))?;
    let packet_start = tags.walk.start.clone();
    #[cfg_attr(not(feature = "aac"), expect(unused_mut, reason = "only AAC says too little"))]
    let mut track = Track {
        samples: None,
        coded_bytes: None,
        ..sound.track(tags.walk.config.clone(), &packet_start)
    };
    #[cfg(feature = "aac")]
    super::guess::correct_output(&mut input, &mut track, &entries)?;
    let mut demuxer = LiveDemuxer {
        clock: Clock::new(&track, usual_step(&entries)),
        list: ListedDemuxer {
            input,
            format: ContainerFormat::Flv,
            delay: sound.new_codec.map_or(0, |codec| codec.delay(&track.codec_config)),
            tracks: [track],
            entries: Vec::new(),
            verify: |_, _| Ok(()),
            next: 0,
            problems: core::mem::take(&mut tags.walk.problems),
            stated: StatedLength::Unneeded,
        },
        tags,
        start: packet_start,
        has_forgotten: false,
    };
    demuxer.add(entries)?;
    Ok(Box::new(demuxer))
}
