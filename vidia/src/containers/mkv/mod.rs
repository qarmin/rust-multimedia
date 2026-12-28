//! Matroska and `WebM`: RFC 9559 on top of EBML, RFC 8794.

#[cfg(feature = "convert")]
mod account;
mod block;
mod checksum;
#[cfg(test)]
#[cfg(feature = "rewrite")]
mod checksum_tests;
#[cfg(feature = "rewrite")]
mod descriptions;
mod element;
mod light;
#[cfg(test)]
#[cfg(feature = "rewrite")]
mod packing_tests;
#[cfg(feature = "repair")]
mod recovery;
#[cfg(feature = "convert")]
mod skeleton;
mod start;
mod tracks;
#[cfg(feature = "rewrite")]
mod writer;

use std::collections::VecDeque;

use block::Block;
use checksum::Correction;
use element::{Children, Element, id, is_top_level, unsigned};
#[cfg(feature = "convert")]
pub(super) use skeleton::empty_file;
use tracks::{MkvTrack, SegmentInfo};

use super::{Demuxer, StatedLength};
use crate::{
    error::{Error, Result},
    limits::{Cancel, Limits},
    media::{MediaInfo, Packet},
    search::occurrences,
};

const MAX_TRACKS: usize = 1024;
const CRC_BYTES: usize = 4;

#[derive(Debug, Clone, Copy)]
struct Cluster {
    /// `None` when the size is unknown; the next top level element ends it then.
    end: Option<usize>,
    time: i64,
}

#[derive(Debug, Clone, Copy)]
struct FrameAt {
    track: usize,
    start: usize,
    end: usize,
    pts: i64,
    key: bool,
    /// The group around a block with one frame, which may say more about it.
    #[cfg(feature = "rewrite")]
    group: Option<Element>,
}

#[derive(Debug, Clone, Default)]
struct Cursor {
    position: usize,
    cluster: Option<Cluster>,
    /// Frames of the current block.
    frames: VecDeque<FrameAt>,
    /// What the checksum of the current cluster says is wrong in it.
    correction: Option<Correction>,
}

#[derive(Debug, Clone)]
pub struct MkvDemuxer<'a> {
    data: &'a [u8],
    limits: Limits,
    cancel: Cancel,
    info: MediaInfo,
    tracks: Vec<MkvTrack<'a>>,
    segment: Element,
    segment_info: SegmentInfo,
    errors: Vec<Error>,
    cursor: Cursor,
    /// Index of the only track to read.
    selected: Option<usize>,
    /// Ticks added to all times, so that the video of a file does not begin before zero.
    moved_by: i64,
    verifies_checksums: bool,
    /// About the packet read last.
    #[cfg(feature = "rewrite")]
    last_group: Option<Element>,
    #[cfg(feature = "rewrite")]
    last_time: i64,
}

impl<'a> MkvDemuxer<'a> {
    pub fn new(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Result<Self> {
        let header = Element::read(data, 0)?;
        let segment = Element::read(data, header.end.unwrap_or(header.start))?;
        if segment.id != id::SEGMENT {
            return Err(Error::Malformed {
                what: "Matroska file: no segment",
                offset: segment.offset as u64,
            });
        }
        Self::with_segment(data, segment, limits, cancel)
    }

    fn with_segment(data: &'a [u8], segment: Element, limits: Limits, cancel: &Cancel) -> Result<Self> {
        let mut demuxer = Self {
            data,
            limits,
            cancel: cancel.clone(),
            info: MediaInfo::default(),
            tracks: Vec::new(),
            segment,
            segment_info: SegmentInfo::default(),
            errors: Vec::new(),
            cursor: Cursor::default(),
            selected: None,
            moved_by: 0,
            verifies_checksums: false,
            #[cfg(feature = "rewrite")]
            last_group: None,
            #[cfg(feature = "rewrite")]
            last_time: 0,
        };
        if segment.end.is_some_and(|end| end > data.len()) {
            demuxer.errors.push(Error::Truncated {
                what: "Matroska segment",
                offset: data.len() as u64,
            });
        }
        demuxer.read_headers()?;
        demuxer.rewind();
        demuxer.moved_by = demuxer.time_before_zero();
        demuxer.rewind();
        Ok(demuxer)
    }

    fn read_headers(&mut self) -> Result<()> {
        let info = self.find_top_level(id::INFO);
        let segment = info.map_or_else(SegmentInfo::default, |info| SegmentInfo::parse(self.data, &info));
        let entries = self.find_top_level(id::TRACKS).ok_or(Error::Malformed {
            what: "Matroska file: no tracks",
            offset: self.segment.start as u64,
        })?;
        for entry in entries.children(self.data) {
            let entry = match entry {
                Ok(entry) if entry.id == id::TRACK_ENTRY => entry,
                Ok(_) => continue,
                Err(error) => {
                    self.errors.push(error);
                    break;
                }
            };
            if self.tracks.len() >= MAX_TRACKS {
                return Err(Error::LimitExceeded {
                    what: "number of tracks",
                    limit: MAX_TRACKS as u64,
                });
            }
            match MkvTrack::parse(self.data, &entry, segment) {
                Ok(track) => self.tracks.push(track),
                Err(error) => self.errors.push(error),
            }
        }
        self.segment_info = segment;
        self.info = MediaInfo {
            duration: segment.duration,
            tracks: self.tracks.iter().map(|track| track.info.clone()).collect(),
        };
        Ok(())
    }

    /// Looks where the seek head points, then through the segment.
    fn find_top_level(&self, id: u32) -> Option<Element> {
        self.named_by_seek_head(id).or_else(|| self.scan_top_level(id))
    }

    fn named_by_seek_head(&self, wanted: u32) -> Option<Element> {
        let head = Element::read(self.data, self.segment.start).ok()?;
        if head.id != id::SEEK_HEAD {
            return None;
        }
        head.children(self.data)
            .flatten()
            .filter(|seek| seek.id == id::SEEK)
            .find_map(|seek| {
                let target = seek.child(self.data, id::SEEK_ID)?.unsigned(self.data)?;
                let position = seek.child(self.data, id::SEEK_POSITION)?.unsigned(self.data)?;
                (target == u64::from(wanted)).then_some(position)
            })
            .and_then(|position| self.element_at_segment_position(position, wanted))
    }

    fn element_at_segment_position(&self, position: u64, wanted: u32) -> Option<Element> {
        let offset = self.segment.start.checked_add(usize::try_from(position).ok()?)?;
        Element::read(self.data, offset).ok().filter(|found| found.id == wanted)
    }

    fn scan_top_level(&self, wanted: u32) -> Option<Element> {
        let mut position = self.segment.start;
        while position < self.data.len() {
            let Ok(element) = Element::read(self.data, position) else {
                position = self.next_cluster(position + 1)?;
                continue;
            };
            if element.id == wanted {
                return Some(element);
            }
            position = match element.end {
                Some(end) if is_top_level(element.id) || element.id == id::VOID || element.id == id::CRC32 => end,
                _ => self.next_cluster(element.start)?,
            };
        }
        None
    }

    /// Offset of the next thing that looks like the start of a cluster.
    fn next_cluster(&self, from: usize) -> Option<usize> {
        occurrences(self.data, from, &id::CLUSTER.to_be_bytes(), &self.cancel).find(|&offset| {
            Element::read(self.data, offset)
                .and_then(|cluster| Element::read(self.data, cluster.start))
                .is_ok_and(|child| matches!(child.id, id::TIMESTAMP | id::CRC32 | id::VOID))
        })
    }

    /// Goes on with the next cluster after damage.
    fn resynchronize(&mut self, from: usize) {
        self.cursor.cluster = None;
        self.cursor.position = self.next_cluster(from).unwrap_or(self.data.len());
    }

    fn truncated(&self, element: &Element) -> Option<Error> {
        element
            .end
            .filter(|&end| end > self.data.len())
            .map(|_| Error::Truncated {
                what: "Matroska element",
                offset: element.offset as u64,
            })
    }

    /// One step at the top level: enters a cluster or skips something else.
    fn step_top_level(&mut self) -> Result<()> {
        let element = match Element::read(self.data, self.cursor.position) {
            Ok(element) if is_top_level(element.id) || matches!(element.id, id::VOID | id::CRC32) => element,
            result => {
                let offset = self.cursor.position;
                self.resynchronize(offset + 1);
                // zeros behind the last element are padding
                let rest = self.data.get(offset..self.cursor.position).unwrap_or_default();
                if rest.iter().all(|&byte| byte == 0) {
                    return Ok(());
                }
                return Err(result.err().unwrap_or(Error::Malformed {
                    what: "Matroska segment: not an element that belongs here",
                    offset: offset as u64,
                }));
            }
        };
        match element.id {
            id::SEGMENT => self.cursor.position = element.start,
            id::CLUSTER => {
                self.cursor.position = element.start;
                self.cursor.cluster = Some(Cluster {
                    end: element.end,
                    time: 0,
                });
            }
            _ => {
                if let Some(end) = element.end {
                    self.cursor.position = end;
                } else {
                    self.resynchronize(element.start);
                    return Err(Error::Malformed {
                        what: "Matroska element of unknown size",
                        offset: element.offset as u64,
                    });
                }
            }
        }
        // the blocks of a cut cluster are looked at one by one
        if element.id != id::CLUSTER
            && let Some(error) = self.truncated(&element)
        {
            return Err(error);
        }
        self.cursor.correction = None;
        self.verify_checksum(&element)
    }

    fn verify_checksum(&mut self, element: &Element) -> Result<()> {
        let complete = element.end.filter(|&end| end <= self.data.len());
        let (true, Some(end)) = (self.verifies_checksums, complete) else {
            return Ok(());
        };
        let stored = Element::read(self.data, element.start)
            .ok()
            .filter(|crc| crc.id == id::CRC32);
        let Some(crc) = stored else { return Ok(()) };
        let expected = crc.payload(self.data).first_chunk::<CRC_BYTES>();
        let covered = self.data.get(crc.end.unwrap_or(end)..end).unwrap_or_default();
        let expected = expected.map(|expected| u32::from_le_bytes(*expected));
        if expected == Some(crc32fast::hash(covered)) {
            return Ok(());
        }
        if element.id == id::CLUSTER {
            let start = end - covered.len();
            self.cursor.correction = expected.and_then(|expected| Correction::find(covered, start, expected));
        }
        Err(Error::Malformed {
            what: "Matroska element: its checksum does not match",
            offset: element.offset as u64,
        })
    }

    /// One step inside a cluster.
    fn step_cluster(&mut self, cluster: Cluster) -> Result<()> {
        let offset = self.cursor.position;
        if cluster.end.is_some_and(|end| offset >= end) {
            self.cursor.cluster = None;
            return Ok(());
        }
        let element = match self.element_in_cluster(offset) {
            Ok(element) => element,
            Err(error) => {
                self.resynchronize(offset + 1);
                return Err(error);
            }
        };
        if cluster.end.is_none() && is_top_level(element.id) {
            self.cursor.cluster = None;
            return Ok(());
        }
        if let Some(error) = self.truncated(&element) {
            self.resynchronize(offset + 1);
            return Err(error);
        }
        let end = element
            .end
            .filter(|&end| cluster.end.is_none_or(|limit| end <= limit) && self.belongs_to_cluster(&element, end));
        let Some(end) = end else {
            self.resynchronize(offset + 1);
            return Err(Error::Malformed {
                what: "Matroska cluster: not an element that belongs here",
                offset: offset as u64,
            });
        };
        self.cursor.position = end;
        match element.id {
            id::TIMESTAMP => {
                let time = unsigned(&self.payload_in_cluster(&element)).and_then(|time| i64::try_from(time).ok());
                self.cursor.cluster = Some(Cluster {
                    time: time.unwrap_or(0),
                    ..cluster
                });
                Ok(())
            }
            id::SIMPLE_BLOCK => self.queue_block(&element, cluster.time, None, None),
            id::BLOCK_GROUP => {
                let payload = self.payload_in_cluster(&element);
                let child = |id| Children::of(&payload).flatten().find(|child| child.id == id);
                let key = child(id::REFERENCE_BLOCK).is_none();
                let block = child(id::BLOCK).ok_or(Error::Malformed {
                    what: "Matroska block group without a block",
                    offset: offset as u64,
                })?;
                self.queue_block(&block.moved(element.start), cluster.time, Some(key), Some(element))
            }
            _ => Ok(()),
        }
    }

    /// Unknown elements have to be skipped, but in a damaged cluster nothing sensible follows them.
    fn belongs_to_cluster(&self, element: &Element, end: usize) -> bool {
        const SILENT_TRACKS: u32 = 0x5854;
        let is_known = |id| {
            matches!(
                id,
                id::TIMESTAMP
                    | id::SIMPLE_BLOCK
                    | id::BLOCK_GROUP
                    | id::POSITION
                    | id::PREVIOUS_SIZE
                    | id::VOID
                    | id::CRC32
                    | SILENT_TRACKS
            )
        };
        is_known(element.id)
            || end == self.data.len()
            || self
                .element_in_cluster(end)
                .is_ok_and(|next| is_known(next.id) || is_top_level(next.id))
    }

    fn queue_block(
        &mut self,
        element: &Element,
        cluster_time: i64,
        key: Option<bool>,
        #[cfg_attr(
            not(feature = "rewrite"),
            expect(unused_variables, reason = "only a new file copies it")
        )]
        group: Option<Element>,
    ) -> Result<()> {
        let malformed = |what| Error::Malformed {
            what,
            offset: element.offset as u64,
        };
        let block = Block::parse(&self.payload_in_cluster(element)).ok_or_else(|| malformed("Matroska block"))?;
        let index = self
            .tracks
            .iter()
            .position(|track| u64::from(track.info.id) == block.track);
        let Some((index, track)) = index.and_then(|index| Some((index, self.tracks.get(index)?))) else {
            // a track whose description was refused has been reported already
            return if self.errors.is_empty() {
                Err(malformed("Matroska block of an unknown track"))
            } else {
                Ok(())
            };
        };
        if self.selected.is_some_and(|selected| selected != index) {
            return Ok(());
        }
        let ticks_per_frame = track
            .info
            .nominal_frame_rate
            .map_or(0.0, |rate| 1.0 / (rate * track.info.time_base.seconds(1)));
        let first = cluster_time
            .saturating_add(i64::from(block.time))
            .saturating_sub(track.delay)
            .saturating_add(self.moved_by);
        #[cfg(feature = "rewrite")]
        let group = group.filter(|_| block.frames.len() == 1);
        for (number, (start, end)) in block.frames.into_iter().enumerate() {
            self.cursor.frames.push_back(FrameAt {
                track: index,
                start: element.start + start,
                end: element.start + end,
                pts: first.saturating_add((number as f64 * ticks_per_frame) as i64),
                key: key.unwrap_or(block.key),
                #[cfg(feature = "rewrite")]
                group,
            });
        }
        Ok(())
    }

    fn packet(&self, frame: FrameAt) -> Result<Option<Packet<'a>>> {
        let (Some(track), Some(data)) = (self.tracks.get(frame.track), self.data.get(frame.start..frame.end)) else {
            return Ok(None);
        };
        if data.len() as u64 > self.limits.max_packet_bytes {
            return Err(Error::LimitExceeded {
                what: "block size in bytes",
                limit: self.limits.max_packet_bytes,
            });
        }
        let stored = self.corrected(data, frame.start);
        Ok(Some(Packet {
            track: track.info.id,
            offset: frame.start as u64,
            pts: Some(frame.pts),
            dts: None,
            key: frame.key,
            new_config: None,
            data: track.packing.unpack(stored, frame.start, self.limits)?,
        }))
    }

    /// Positions of the clusters that the index names for the entries of the track at or before `pts`.
    fn indexed_clusters(&self, track: u32, pts: i64) -> Vec<u64> {
        let Some(cues) = self.find_top_level(id::CUES) else {
            return Vec::new();
        };
        let number = |element: &Element, id| element.child(self.data, id)?.unsigned(self.data);
        let mut positions = Vec::new();
        for point in cues
            .children(self.data)
            .flatten()
            .filter(|point| point.id == id::CUE_POINT)
        {
            let time = number(&point, id::CUE_TIME).and_then(|time| i64::try_from(time).ok());
            if time.is_none_or(|time| time > pts) {
                break;
            }
            let places = point.children(self.data).flatten();
            let of_track = places
                .filter(|place| place.id == id::CUE_TRACK_POSITIONS)
                .filter(|place| number(place, id::CUE_TRACK) == Some(u64::from(track)));
            positions.extend(of_track.filter_map(|place| number(&place, id::CUE_CLUSTER_POSITION)));
        }
        positions.dedup();
        positions
    }

    /// Where the last key packet at or before `pts` is read next, if there is one from here on.
    fn last_key_from(&mut self, position: usize, pts: i64) -> Result<Option<Cursor>> {
        self.cursor = Cursor {
            position,
            ..Cursor::default()
        };
        let mut best = None;
        loop {
            self.cancel.check()?;
            // the queue is taken apart by next_packet, so the state is kept from before the call
            let before = self.cursor.clone();
            match self.next_packet() {
                Ok(Some(packet)) if packet.pts.is_none_or(|time| time <= pts) => {
                    if packet.key {
                        best = Some(before);
                    }
                }
                Ok(_) => return Ok(best),
                Err(_) => {}
            }
        }
    }
}

impl<'a> Demuxer<'a> for MkvDemuxer<'a> {
    fn boxed_clone(&self) -> Box<dyn Demuxer<'a> + Send + 'a> {
        Box::new(self.clone())
    }

    fn info(&self) -> &MediaInfo {
        &self.info
    }

    fn structure_errors(&self) -> &[Error] {
        &self.errors
    }

    fn stated_length(&self) -> StatedLength {
        // whoever wrote the index at the end has finished the file
        let has_index = || self.find_top_level(id::CUES).is_some();
        match self.segment_info.duration {
            Some(duration) if self.segment.end.is_none() && !has_index() => StatedLength::Expected(duration),
            Some(duration) => StatedLength::Told(duration),
            None if !self.segment_info.has_duration && has_index() => StatedLength::Unneeded,
            None => StatedLength::Missing,
        }
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'a>>> {
        let end = self.segment.end.unwrap_or(self.data.len()).min(self.data.len());
        loop {
            self.cancel.check()?;
            if let Some(frame) = self.cursor.frames.pop_front() {
                #[cfg(feature = "rewrite")]
                {
                    (self.last_group, self.last_time) = (frame.group, frame.pts);
                }
                if let Some(packet) = self.packet(frame)? {
                    return Ok(Some(packet));
                }
            } else if self.cursor.position >= end {
                return Ok(None);
            } else if let Some(cluster) = self.cursor.cluster {
                self.step_cluster(cluster)?;
            } else {
                self.step_top_level()?;
            }
        }
    }

    fn rewind(&mut self) {
        self.selected = None;
        self.cursor = Cursor {
            position: self.segment.start,
            ..Cursor::default()
        };
    }

    fn seek(&mut self, track: u32, pts: i64) -> Result<()> {
        self.rewind();
        let index = self
            .tracks
            .iter()
            .position(|candidate| candidate.info.id == track)
            .ok_or(Error::Malformed {
                what: "seek: unknown track",
                offset: 0,
            })?;
        self.selected = Some(index);
        let clusters = self.indexed_clusters(track, pts.saturating_sub(self.moved_by));
        // some indexes name clusters without a key picture, so the search goes back in growing steps
        let mut back = 1;
        while let Some(&position) = clusters.len().checked_sub(back).and_then(|entry| clusters.get(entry)) {
            back *= 2;
            let Some(cluster) = self.element_at_segment_position(position, id::CLUSTER) else {
                continue;
            };
            if let Some(best) = self.last_key_from(cluster.offset, pts)? {
                self.cursor = best;
                return Ok(());
            }
        }
        let start = self.segment.start;
        let best = self.last_key_from(start, pts)?;
        self.cursor = best.unwrap_or_else(|| Cursor {
            position: start,
            ..Cursor::default()
        });
        Ok(())
    }

    fn verify_checksums(&mut self, enabled: bool) {
        self.verifies_checksums = enabled;
    }
}
