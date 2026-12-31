//! Matroska and `WebM`: RFC 9559 on top of EBML, RFC 8794.

#[cfg(feature = "convert")]
mod account;
mod block;
mod checksum;
#[cfg(test)]
#[cfg(feature = "rewrite")]
mod checksum_tests;
mod clusters;
mod damaged_clusters;
#[cfg(feature = "rewrite")]
mod descriptions;
mod element;
mod head;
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
#[cfg(all(
    feature = "repair",
    feature = "mp4",
    feature = "sound",
    any(feature = "h264", feature = "hevc")
))]
mod undescribed;
#[cfg(feature = "rewrite")]
mod writer;

use std::collections::VecDeque;

use checksum::Correction;
use element::{Element, id, is_top_level};
#[cfg(feature = "repair")]
pub(crate) use head::MendedHead;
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
    /// More than one byte of the cluster is wrong or missing, as its checksum or its size tells.
    is_badly_damaged: bool,
}

#[derive(Debug, Clone)]
pub struct MkvDemuxer<'a> {
    data: &'a [u8],
    /// Stands for the bytes in front of the first cluster when those are damaged, else empty.
    head: &'a [u8],
    /// Where the blocks begin and the time of their cluster, when `head` describes the whole file and lies nowhere in it.
    first_block: Option<(usize, i64)>,
    limits: Limits,
    cancel: Cancel,
    info: MediaInfo,
    tracks: Vec<MkvTrack<'a>>,
    segment: Element,
    /// Where the content ends that goes on behind the stated end of the segment, once it was seen to do so.
    longer_end: Option<usize>,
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
    #[cfg(feature = "repair")]
    gap: recovery::Gap,
}

impl<'a> MkvDemuxer<'a> {
    pub fn new(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Result<Self> {
        let mended = head::mend(data, cancel);
        let damage = mended.iter().flat_map(|mended| &mended.damage);
        let mut damage = damage.map(|&(what, offset)| Error::Malformed {
            what,
            offset: offset as u64,
        });
        match Self::with_head(data, &[], None, limits, cancel) {
            Ok(mut demuxer) => {
                demuxer.errors.extend(damage);
                Ok(demuxer)
            }
            Err(error) => Err(damage.next().unwrap_or(error)),
        }
    }

    /// Opens a file with other bytes in front of the first cluster than its own.
    fn with_head(
        data: &'a [u8],
        head: &'a [u8],
        first_block: Option<(usize, i64)>,
        limits: Limits,
        cancel: &Cancel,
    ) -> Result<Self> {
        let start = if head.is_empty() { data } else { head };
        let header = Element::read(start, 0)?;
        let segment = Element::read(start, header.end.unwrap_or(header.start))?;
        if segment.id != id::SEGMENT {
            return Err(Error::Malformed {
                what: "Matroska file: no segment",
                offset: segment.offset as u64,
            });
        }
        Self::with_segment(data, head, first_block, segment, limits, cancel)
    }

    fn with_segment(
        data: &'a [u8],
        head: &'a [u8],
        first_block: Option<(usize, i64)>,
        segment: Element,
        limits: Limits,
        cancel: &Cancel,
    ) -> Result<Self> {
        let mut demuxer = Self {
            data,
            head,
            first_block,
            limits,
            cancel: cancel.clone(),
            info: MediaInfo::default(),
            tracks: Vec::new(),
            segment,
            longer_end: None,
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
            #[cfg(feature = "repair")]
            gap: recovery::Gap::default(),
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

    /// The bytes that an element at this place is read from.
    fn bytes_at(&self, offset: usize) -> &'a [u8] {
        if offset < self.head.len() { self.head } else { self.data }
    }

    /// The bytes that the element is read from at which the cursor stands.
    fn bytes_at_cursor(&self) -> &'a [u8] {
        if self.first_block.is_some() {
            self.data
        } else {
            self.bytes_at(self.cursor.position)
        }
    }

    fn read_headers(&mut self) -> Result<()> {
        let info = self.find_top_level(id::INFO);
        let segment = info.map_or_else(SegmentInfo::default, |info| {
            SegmentInfo::parse(self.bytes_at(info.offset), &info)
        });
        let entries = self.find_top_level(id::TRACKS).ok_or(Error::Malformed {
            what: "Matroska file: no tracks",
            offset: self.segment.start as u64,
        })?;
        let bytes = self.bytes_at(entries.offset);
        for entry in entries.children(bytes) {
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
            match MkvTrack::parse(bytes, &entry, segment) {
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
        let bytes = self.bytes_at(self.segment.start);
        let head = Element::read(bytes, self.segment.start).ok()?;
        if head.id != id::SEEK_HEAD {
            return None;
        }
        head.children(bytes)
            .flatten()
            .filter(|seek| seek.id == id::SEEK)
            .find_map(|seek| {
                let target = seek.child(bytes, id::SEEK_ID)?.unsigned(bytes)?;
                let position = seek.child(bytes, id::SEEK_POSITION)?.unsigned(bytes)?;
                (target == u64::from(wanted)).then_some(position)
            })
            .and_then(|position| self.element_at_segment_position(position, wanted))
    }

    fn element_at_segment_position(&self, position: u64, wanted: u32) -> Option<Element> {
        let offset = self.segment.start.checked_add(usize::try_from(position).ok()?)?;
        Element::read(self.bytes_at(offset), offset)
            .ok()
            .filter(|found| found.id == wanted)
    }

    fn scan_top_level(&self, wanted: u32) -> Option<Element> {
        let mut position = self.segment.start;
        while position < self.data.len() {
            let Ok(element) = Element::read(self.bytes_at(position), position) else {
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

    /// The end of the segment. What reaches over the stated one shows that bytes were added in front of it, and everything up to
    /// the start of another file belongs to it.
    fn end(&mut self) -> usize {
        let length = self.data.len();
        let stated = self.segment.end.map_or(length, |end| end.min(length));
        if self.cursor.position <= stated {
            return stated;
        }
        let (data, cancel) = (self.data, &self.cancel);
        *self.longer_end.get_or_insert_with(|| {
            let another_file = id::EBML.to_be_bytes();
            let mut others = occurrences(data, stated, &another_file, cancel);
            others.next().unwrap_or(length)
        })
    }

    /// Goes on with the next cluster after damage.
    fn resynchronize(&mut self, from: usize) {
        #[cfg(feature = "repair")]
        {
            self.gap.is_open = true;
        }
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
        let element = match Element::read(self.bytes_at_cursor(), self.cursor.position) {
            Ok(element) if is_top_level(element.id) || matches!(element.id, id::VOID | id::CRC32) => element,
            result => {
                let offset = self.cursor.position;
                if let Some(error) = self.enter_damaged_cluster(offset) {
                    return Err(error);
                }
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
                let is_plain = self.begins_content(element.start);
                if !is_plain && let Some(error) = self.enter_damaged_cluster(element.offset) {
                    return Err(error);
                }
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
        self.cursor.is_badly_damaged = self.truncated(&element).is_some();
        self.verify_checksum(&element)
    }

    fn verify_checksum(&mut self, element: &Element) -> Result<()> {
        let complete = element.end.filter(|&end| end <= self.data.len());
        let (true, Some(end)) = (self.verifies_checksums, complete) else {
            return Ok(());
        };
        let bytes = if self.first_block.is_some() {
            self.data
        } else {
            self.bytes_at(element.offset)
        };
        let stored = Element::read(bytes, element.start)
            .ok()
            .filter(|crc| crc.id == id::CRC32);
        let Some(crc) = stored else { return Ok(()) };
        let expected = crc.payload(bytes).first_chunk::<CRC_BYTES>();
        let covered = bytes.get(crc.end.unwrap_or(end)..end).unwrap_or_default();
        let expected = expected.map(|expected| u32::from_le_bytes(*expected));
        if expected == Some(crc32fast::hash(covered)) {
            return Ok(());
        }
        if element.id == id::CLUSTER {
            let start = end - covered.len();
            self.cursor.correction = expected.and_then(|expected| Correction::find(covered, start, expected));
            self.cursor.is_badly_damaged = self.cursor.correction.is_none();
        }
        Err(Error::Malformed {
            what: "Matroska element: its checksum does not match",
            offset: element.offset as u64,
        })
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
        let bytes = self.bytes_at(cues.offset);
        let number = |element: &Element, id| element.child(bytes, id)?.unsigned(bytes);
        let mut positions = Vec::new();
        for point in cues.children(bytes).flatten().filter(|point| point.id == id::CUE_POINT) {
            let time = number(&point, id::CUE_TIME).and_then(|time| i64::try_from(time).ok());
            if time.is_none_or(|time| time > pts) {
                break;
            }
            let places = point.children(bytes).flatten();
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
        loop {
            self.cancel.check()?;
            if let Some(frame) = self.cursor.frames.pop_front() {
                #[cfg(feature = "rewrite")]
                {
                    (self.last_group, self.last_time) = (frame.group, frame.pts);
                }
                if let Some(packet) = self.packet(frame)? {
                    #[cfg(feature = "repair")]
                    self.notice_gap(frame.track, &packet);
                    return Ok(Some(packet));
                }
            } else if self.cursor.position >= self.end() {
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
        #[cfg(feature = "repair")]
        {
            self.gap = recovery::Gap::default();
        }
        self.cursor = Cursor {
            position: self.first_block.map_or(self.segment.start, |(place, _)| place),
            cluster: self.first_block.map(|(_, time)| Cluster { end: None, time }),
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
