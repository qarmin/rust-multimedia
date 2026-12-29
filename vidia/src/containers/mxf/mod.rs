//! MXF (SMPTE ST 377-1) with the generic container (SMPTE ST 379), the files of studios and professional cameras.

mod aes3;
mod clip;
mod coded;
mod descriptor;
mod index;
mod klv;
mod metadata;
#[cfg(feature = "rewrite")]
mod rewrite;

use std::{borrow::Cow, ops::Range};

use clip::Clip;
use coded::{codec_of, is_key, size_in};
use descriptor::Mapping;
use index::Layout;
use klv::{Kind, Klv, LONGEST_HEAD, SMPTE, is_landmark};
use metadata::{Partition, Source, read_tracks};

use super::{Demuxer, StatedLength};
use crate::{
    error::{Error, Result},
    format::mxf_start,
    limits::{Cancel, Limits},
    media::{MediaInfo, Packet, TimeBase, Track, TrackKind, VideoCodec},
    search::occurrences,
};

/// Elements among which the first one of a track is looked for, and those of one edit unit.
const PROBED_ELEMENTS: usize = 1 << 12;
const ELEMENTS_OF_UNIT: usize = 1 << 8;
/// Partitions whose metadata are read until some have tracks.
const MOST_ATTEMPTS: usize = 1 << 6;

/// A place in the file and all that reading from there needs.
#[derive(Debug, Clone, Default)]
struct Cursor<'a> {
    position: usize,
    /// The container that has essence in the current partition.
    body: u32,
    is_in_footer: bool,
    /// Edit units that were read, by source.
    units: Vec<i64>,
    /// An element with many packets that is being read.
    clip: Option<Clip<'a>>,
}

#[derive(Debug, Clone)]
pub struct MxfDemuxer<'a> {
    data: &'a [u8],
    limits: Limits,
    cancel: Cancel,
    info: MediaInfo,
    /// One for each track, whose number is one more than the place here.
    sources: Vec<Source>,
    layout: Layout<'a>,
    /// Place of the header partition.
    first: usize,
    /// Place of the footer partition as the first one tells it.
    footer: Option<usize>,
    cursor: Cursor<'a>,
    /// The only track that is wanted, by its place among the sources.
    selected: Option<usize>,
    /// What is missing at the end was reported.
    is_finished: bool,
}

impl<'a> MxfDemuxer<'a> {
    pub fn new(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Result<Self> {
        let malformed = |offset| Error::Malformed {
            what: "MXF header partition",
            offset,
        };
        let first = mxf_start(data).ok_or_else(|| malformed(0))?;
        let pack = Klv::parse(data, first).ok_or_else(|| malformed(first as u64))?;
        let header = Partition::parse(data, &pack)?;
        let layout = Layout::read(data, first, &header, cancel)?;
        let mut demuxer = Self {
            data,
            limits,
            cancel: cancel.clone(),
            info: MediaInfo::default(),
            sources: Vec::new(),
            layout,
            first,
            footer: usize::try_from(header.footer)
                .ok()
                .filter(|&footer| footer > 0)
                .and_then(|footer| first.checked_add(footer)),
            cursor: Cursor::default(),
            selected: None,
            is_finished: false,
        };
        demuxer.find_tracks(&header)?;
        if demuxer.sources.is_empty() {
            return Err(Error::Unsupported(
                "MXF without a description of essence in it".to_owned(),
            ));
        }
        for number in 0..demuxer.sources.len() {
            demuxer.examine(number)?;
        }
        demuxer.info.duration = demuxer.info.tracks.iter().filter_map(|track| track.duration).max();
        demuxer.rewind();
        Ok(demuxer)
    }

    /// The metadata of the header count when they are final, else those of the footer; both may repeat in between.
    fn find_tracks(&mut self, header: &Partition) -> Result<()> {
        let has_metadata = |place: &usize| {
            let pack = Klv::parse(self.data, *place);
            let partition = pack.and_then(|pack| Partition::parse(self.data, &pack).ok());
            partition.is_some_and(|partition| partition.metadata_size > 0)
        };
        let mut places = self.layout.partitions.clone();
        places.sort_unstable();
        let mut places: Vec<_> = places
            .into_iter()
            .rev()
            .filter(has_metadata)
            .take(MOST_ATTEMPTS)
            .collect();
        if header.is_closed {
            places.insert(0, self.first);
        }
        places.push(self.first);
        for place in places {
            let Some(pack) = Klv::parse(self.data, place) else {
                continue;
            };
            let found = read_tracks(self.data, pack.end, &self.cancel)?;
            if !found.is_empty() {
                (self.info.tracks, self.sources) = found.into_iter().unzip();
                break;
            }
        }
        Ok(())
    }

    /// Finds out from the first element of a track what the metadata do not tell.
    fn examine(&mut self, number: usize) -> Result<()> {
        let Some(source) = self.sources.get(number).copied() else {
            return Ok(());
        };
        let first = self.first_element(&source)?;
        let is_clip = is_clip(&source) || first.is_some_and(|data| self.has_many_units(source.body, data));
        if let Some(source) = self.sources.get_mut(number) {
            source.is_clip = is_clip;
        }
        let Some(track) = self.info.tracks.get_mut(number) else {
            return Ok(());
        };
        match &mut track.kind {
            TrackKind::Video(video) => {
                let data = first.unwrap_or_default();
                video.codec = codec_of(source.described.mapping, data);
                if let Some((width, height)) = size_in(video.codec, data) {
                    (video.width, video.height) = (width, height);
                }
            }
            TrackKind::Audio { .. } => {
                if let (true, Some((rate, _))) = (is_clip, source.described.samples) {
                    let ticks = |units: i64| (track.time_base.seconds(units) * f64::from(rate)).round() as i64;
                    let (origin, length) = (ticks(source.origin), source.length.map(ticks));
                    track.time_base = TimeBase::new(1, rate);
                    if let Some(source) = self.sources.get_mut(number) {
                        (source.origin, source.length) = (origin, length);
                    }
                }
            }
            TrackKind::Other => {}
        }
        Ok(())
    }

    /// Whether an element is larger than an edit unit of its container. The keys and labels of some writers say wrongly
    /// that every picture has its own.
    fn has_many_units(&self, body: u32, element: &[u8]) -> bool {
        let unit = self
            .layout
            .offset_of(body, 1)
            .zip(self.layout.offset_of(body, 0))
            .and_then(|(second, first)| second.checked_sub(first));
        unit.is_some_and(|unit| unit > 0 && element.len() as u64 > unit)
    }

    fn first_element(&self, source: &Source) -> Result<Option<&'a [u8]>> {
        for start in [self.layout.start_of(source.body), Some(self.first)]
            .into_iter()
            .flatten()
        {
            let mut position = start;
            for _ in 0..PROBED_ELEMENTS {
                self.cancel.check()?;
                let Some(klv) = Klv::parse(self.data, position) else {
                    break;
                };
                let data = klv.data(self.data);
                if klv.kind == Kind::Essence(source.number) && !data.is_empty() {
                    return Ok(Some(data));
                }
                position = klv.end;
            }
        }
        Ok(None)
    }

    /// The next element. After damage reading goes on with the next one that can be found.
    fn next_klv(&mut self) -> Result<Option<Klv>> {
        let start = self.cursor.position;
        if start >= self.data.len() {
            return self.finish();
        }
        let offset = start as u64;
        let Some(klv) = Klv::parse(self.data, start) else {
            let rest = self.data.get(start..).unwrap_or_default();
            let is_padding = self.cursor.is_in_footer && rest.iter().all(|&byte| byte == 0);
            let is_found = !is_padding && self.go_to_landmark(start + 1);
            if is_padding {
                self.cursor.position = self.data.len();
                return Ok(None);
            }
            return Err(if !is_found && rest.len() < LONGEST_HEAD {
                self.is_finished = true;
                Error::Truncated {
                    what: "MXF element",
                    offset,
                }
            } else {
                Error::Malformed {
                    what: "MXF key",
                    offset,
                }
            });
        };
        if klv.end <= self.data.len() {
            self.cursor.position = klv.end;
            return Ok(Some(klv));
        }
        if self.source_of(&klv).is_some_and(|(_, source)| source.is_clip) {
            // whatever the file still has of a clip can be read, and the end reports what is missing
            self.footer = Some(self.footer.map_or(klv.end, |footer| footer.max(klv.end)));
            self.cursor.position = self.data.len();
            return Ok(Some(klv));
        }
        Err(if self.go_to_landmark(klv.value) {
            Error::Malformed {
                what: "length of an MXF element",
                offset,
            }
        } else {
            self.is_finished = true;
            Error::Truncated {
                what: "MXF element",
                offset,
            }
        })
    }

    /// Goes on with the next partition or element behind damage, or to the end of the file when there is none.
    fn go_to_landmark(&mut self, from: usize) -> bool {
        let is_place = |place: &usize| self.data.get(*place..).is_some_and(is_landmark);
        let found = occurrences(self.data, from, SMPTE, &self.cancel).find(is_place);
        self.cursor.position = found.unwrap_or(self.data.len());
        let Some(found) = found else { return false };
        // with an index the edit units are counted right again
        let following = self.layout.first_from(self.cursor.body, found);
        if let Some((unit, place)) = following.filter(|&(_, place)| Klv::parse(self.data, place).is_some()) {
            // a partition may have another container, whose elements must not be passed over
            if Klv::parse(self.data, found).is_none_or(|klv| klv.kind != Kind::Partition) {
                self.cursor.position = place;
            }
            for (units, source) in self.cursor.units.iter_mut().zip(&self.sources) {
                if source.body == self.cursor.body {
                    *units = unit;
                }
            }
        }
        true
    }

    /// Reports once that the file ends before its footer.
    fn finish(&mut self) -> Result<Option<Klv>> {
        let is_reported = std::mem::replace(&mut self.is_finished, true);
        let is_cut = self.footer.is_some_and(|footer| footer >= self.data.len());
        if is_cut && !is_reported {
            return Err(Error::Truncated {
                what: "MXF file",
                offset: self.data.len() as u64,
            });
        }
        Ok(None)
    }

    /// The track that an element belongs to.
    fn source_of(&self, klv: &Klv) -> Option<(usize, Source)> {
        let Kind::Essence(number) = klv.kind else { return None };
        let body = self.cursor.body;
        let is_it = |source: &Source| source.number == number && (source.body == body || source.body == 0 || body == 0);
        let place = self.sources.iter().position(is_it)?;
        Some((place, *self.sources.get(place)?))
    }

    fn codec(&self, number: usize) -> Option<VideoCodec> {
        self.info.tracks.get(number)?.video().map(|video| video.codec)
    }

    /// Reads one element, which may have a packet.
    fn open_element(&mut self, klv: &Klv) -> Result<Option<Packet<'a>>> {
        match klv.kind {
            Kind::Partition => {
                /// Byte 14 of the key.
                const FOOTER: u8 = 4;
                let partition = Partition::parse(self.data, klv)?;
                self.cursor.body = partition.body;
                self.cursor.is_in_footer = self.data.get(klv.start + 13) == Some(&FOOTER);
                return Ok(None);
            }
            Kind::RandomIndex => {
                self.cursor.position = self.data.len();
                self.is_finished = true;
                return Ok(None);
            }
            _ => {}
        }
        let Some((number, source)) = self.source_of(klv) else {
            return Ok(None);
        };
        if self.selected.is_some_and(|selected| selected != number) {
            return Ok(None);
        }
        let Some(units) = self.cursor.units.get_mut(number) else {
            return Ok(None);
        };
        let unit = *units;
        let place = klv.value..klv.end.min(self.data.len());
        if source.is_clip {
            let codec = self.codec(number);
            let clip = Clip::new(
                self.data,
                place,
                (number, &source),
                (codec, unit),
                (self.limits, &self.cancel),
            )?;
            self.cursor.clip = Some(clip);
            return Ok(None);
        }
        *units += 1;
        // tracks have empty elements where there is nothing to put into an edit unit
        if place.is_empty() {
            return Ok(None);
        }
        let packet = self.packet(number, place, unit)?;
        Ok(Some(packet).filter(|packet| !packet.data.is_empty()))
    }

    fn packet(&self, number: usize, place: Range<usize>, unit: i64) -> Result<Packet<'a>> {
        let limit = self.limits.max_packet_bytes;
        if place.len() as u64 > limit {
            return Err(Error::LimitExceeded {
                what: "packet size in bytes",
                limit,
            });
        }
        let offset = place.start as u64;
        let data = self.data.get(place).unwrap_or_default();
        let origin = self.sources.get(number).map_or(0, |source| source.origin);
        let time = Some(unit - origin);
        Ok(Packet {
            track: number as u32 + 1,
            offset,
            // elements lie in the order of decoding, the times of display follow from the streams
            pts: time,
            dts: time,
            key: self.codec(number).is_none_or(|codec| is_key(codec, data)),
            new_config: None,
            data: self
                .sound_of_words(number, data)
                .map_or(Cow::Borrowed(data), Cow::Owned),
        })
    }

    /// The samples of an element of D-10, `None` for all others.
    fn sound_of_words(&self, number: usize, element: &[u8]) -> Option<Vec<u8>> {
        let source = self.sources.get(number).filter(|source| aes3::is_aes3(source.number))?;
        let (_, block) = source.described.samples?;
        let TrackKind::Audio { channels, .. } = self.info.tracks.get(number)?.kind else {
            return None;
        };
        Some(aes3::samples(element, block as usize, channels.into()))
    }

    /// The next packet of an element that has many.
    fn next_of_clip(&mut self) -> Result<Option<Packet<'a>>> {
        let Some(clip) = &mut self.cursor.clip else {
            return Ok(None);
        };
        let number = clip.source;
        let piece = loop {
            match clip.next(&self.layout)? {
                Some(piece) if piece.place.is_empty() => self.cancel.check()?,
                piece => break piece,
            }
        };
        if let Some(units) = self.cursor.units.get_mut(number) {
            *units = clip.unit;
        }
        if let Some(piece) = piece {
            return self.packet(number, piece.place, piece.unit).map(Some);
        }
        self.cursor.clip = None;
        Ok(None)
    }

    /// Goes to the last key packet up to an edit unit with the help of the index. `false` when it does not tell.
    fn seek_by_index(&mut self, number: usize, unit: i64) -> Result<bool> {
        let Some(source) = self.sources.get(number).copied() else {
            return Ok(false);
        };
        let Some(count) = self.layout.count(source.body).or(source.length) else {
            return Ok(false);
        };
        let codec = self.codec(number);
        for unit in (0..=unit.min(count - 1)).rev() {
            self.cancel.check()?;
            let Some(mut position) = self.layout.place_of(source.body, unit) else {
                return Ok(false);
            };
            let mut found = None;
            for _ in 0..ELEMENTS_OF_UNIT {
                let Some(klv) = Klv::parse(self.data, position) else {
                    break;
                };
                position = klv.end;
                if klv.kind == Kind::Essence(source.number) {
                    found = Some(klv);
                    break;
                }
            }
            let Some(klv) = found else { return Ok(false) };
            let data = klv.data(self.data);
            if !data.is_empty() && codec.is_none_or(|codec| is_key(codec, data)) {
                self.cursor.position = klv.start;
                self.cursor.body = source.body;
                if let Some(units) = self.cursor.units.get_mut(number) {
                    *units = unit;
                }
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Reads from the start to find the last key packet up to an edit unit.
    fn seek_by_reading(&mut self, number: usize, unit: i64, pts: i64) -> Result<()> {
        let mut target = self.cursor.clone();
        let mut is_found = false;
        loop {
            let before = self.cursor.clone();
            match self.next_packet() {
                Ok(Some(packet)) => {
                    if let Some(clip) = &mut self.cursor.clip {
                        let codec = self.info.tracks.get(number).and_then(Track::video);
                        let is_start = |data: &[u8]| codec.is_none_or(|video| is_key(video.codec, data));
                        return clip.seek((self.data, &self.layout), unit, is_start);
                    }
                    if packet.key && (!is_found || packet.pts.is_some_and(|found| found <= pts)) {
                        target = before;
                        is_found = true;
                    }
                    if packet.pts.is_some_and(|found| found > pts) {
                        break;
                    }
                }
                Ok(None) => break,
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(_) => {}
            }
        }
        self.cursor = target;
        self.is_finished = false;
        Ok(())
    }
}

impl<'a> Demuxer<'a> for MxfDemuxer<'a> {
    fn boxed_clone(&self) -> Box<dyn Demuxer<'a> + Send + 'a> {
        Box::new(self.clone())
    }

    fn info(&self) -> &MediaInfo {
        &self.info
    }

    fn stated_length(&self) -> StatedLength {
        self.info.duration.map_or(StatedLength::Missing, StatedLength::Told)
    }

    fn structure_errors(&self) -> &[Error] {
        &[]
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'a>>> {
        loop {
            self.cancel.check()?;
            if let Some(packet) = self.next_of_clip()? {
                return Ok(Some(packet));
            }
            let Some(klv) = self.next_klv()? else {
                return Ok(None);
            };
            if let Some(packet) = self.open_element(&klv)? {
                return Ok(Some(packet));
            }
        }
    }

    fn rewind(&mut self) {
        self.cursor = Cursor {
            position: self.first,
            units: vec![0; self.sources.len()],
            ..Cursor::default()
        };
        self.selected = None;
        self.is_finished = false;
    }

    fn seek(&mut self, track: u32, pts: i64) -> Result<()> {
        self.rewind();
        let Some(number) = self.info.tracks.iter().position(|known| known.id == track) else {
            return Ok(());
        };
        self.selected = Some(number);
        let source = self.sources.get(number).copied();
        let origin = source.map_or(0, |source| source.origin);
        let unit = pts.saturating_add(origin).max(0);
        let has_clip = source.is_some_and(|source| source.is_clip);
        if !has_clip && self.seek_by_index(number, unit)? {
            return Ok(());
        }
        self.seek_by_reading(number, unit, pts)
    }
}

/// Whether a single element has all that there is of the track by the type of the element, byte 15 of its key.
fn is_clip(source: &Source) -> bool {
    let [_, _, element, _] = source.number.to_be_bytes();
    match source.described.mapping {
        Mapping::Stream => element == 0x06,
        Mapping::Dv => element == 0x02,
        Mapping::Uncompressed => element == 0x03,
        Mapping::Pcm => matches!(element, 0x02 | 0x04),
        Mapping::Jpeg2000 => element == 0x09,
        Mapping::Vc1 => element == 0x0B,
        Mapping::Vc3 => element == 0x0D,
        Mapping::Prores => false,
    }
}

#[cfg(test)]
mod tests;
