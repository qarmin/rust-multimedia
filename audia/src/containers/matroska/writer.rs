//! Writes a file with new clusters and new tables around packets that are copied.

use alloc::{boxed::Box, vec::Vec};
use core::ops::Range;

use super::{
    BlockPlace, checksums,
    ebml::Element,
    encode::{element, header, id_bytes, number, uint},
    ids::{
        BLOCK, BLOCK_GROUP, CHECKSUM, CLUSTER, CUE_CLUSTER_POSITION, CUE_POINT, CUE_TIME, CUE_TRACK,
        CUE_TRACK_POSITIONS, CUES, DISCARD_PADDING, DOC_TYPE, DOC_TYPE_READ_VERSION, DOC_TYPE_VERSION, DURATION, EBML,
        EBML_MAX_ID_BYTES, EBML_MAX_SIZE_BYTES, EBML_READ_VERSION, EBML_VERSION, INFO, SEEK, SEEK_HEAD, SEEK_ID,
        SEEK_POSITION, SEGMENT, SIMPLE_BLOCK, TIMESTAMP, TIMESTAMP_SCALE, TRACKS, VOID, is_top,
    },
    remains::Description,
};
#[cfg(feature = "cut")]
use super::{
    ids::{CHAPTERS, CODEC_DELAY, ENCODINGS, TAGS, TRACK, TRACK_NUMBER},
    statistics,
};
use crate::{
    control::Control,
    error::{Error, Result},
    input::Input,
    output::Output,
};

const MUXING_APP: u32 = 0x4d80;
const WRITING_APP: u32 = 0x5741;

const CHECKSUM_BYTES: usize = 4;
/// A size of 8 bytes has this marker, so that it can be written before it is known.
const LONG_SIZE: u64 = 1 << 56;
/// Room for the table of elements at the start.
const SEEK_HEAD_BYTES: usize = 256;
/// Pieces of one cluster.
const MAX_PARTS: usize = 1 << 12;
/// A larger cluster would be bad for seeking.
const MAX_CLUSTER_BYTES: u64 = 5 << 20;
/// Ticks from the start of a cluster, a little less than its field allows.
const MAX_CLUSTER_TICKS: u64 = 30_000;
const MAX_CUES: usize = 1 << 20;
const MAX_TRACKS_BYTES: u64 = 1 << 24;
/// Longer tags are copied with all that is in them.
#[cfg(feature = "cut")]
const MAX_TAGS_BYTES: u64 = 1 << 24;

/// A packet of the old file or a new one.
#[derive(Debug, Clone)]
pub(crate) enum Content {
    File(Range<u64>),
    New(Vec<u8>),
}

impl Content {
    fn len(&self) -> u64 {
        match self {
            Self::File(place) => place.end - place.start,
            Self::New(data) => data.len() as u64,
        }
    }
}

#[derive(Debug)]
struct Cue {
    ticks: u64,
    track: u64,
    /// Place of the cluster.
    cluster: u64,
}

/// A cluster that was not written yet.
#[derive(Debug, Default)]
struct Cluster {
    ticks: u64,
    parts: Vec<Content>,
    bytes: u64,
    cues: Vec<(u64, u64)>,
}

#[derive(Debug)]
pub(crate) struct SegmentWriter {
    description: Description,
    /// Where the body of the segment begins, from which places are counted.
    segment: u64,
    /// Place of the length of the file.
    duration: u64,
    /// Place of the delay of the only track.
    #[cfg(feature = "cut")]
    delay: u64,
    /// The new file has only a part of the sound.
    #[cfg(feature = "cut")]
    is_part: bool,
    tops: Vec<(u32, u64)>,
    /// The description of the tracks and its place.
    tracks: Option<(u64, Vec<u8>)>,
    cluster: Option<Cluster>,
    cues: Vec<Cue>,
}

/// What tells that this is Matroska.
pub(super) fn header_of_file(is_webm: bool) -> Vec<u8> {
    let name: &[u8] = if is_webm { b"webm" } else { b"matroska" };
    let fields = [
        uint(EBML_VERSION, 1),
        uint(EBML_READ_VERSION, 1),
        uint(EBML_MAX_ID_BYTES, 4),
        uint(EBML_MAX_SIZE_BYTES, 8),
        element(DOC_TYPE, name),
        uint(DOC_TYPE_VERSION, 4),
        uint(DOC_TYPE_READ_VERSION, 2),
    ];
    element(EBML, &fields.concat())
}

/// An element of the old file with a checksum that fits. Its size is written anew, because reading may have corrected it.
fn copy_element(input: &mut Input<'_>, old: Element, end: u64, out: &mut Output<'_>) -> Result<()> {
    out.write(&header(old.id, end - old.body))?;
    let Some((told, covers)) = checksums::told(input, old, end)? else {
        return out.copy(input, old.body..end);
    };
    out.copy(input, old.body..covers.start - told.len() as u64)?;
    let right = checksums::compute(input, covers.clone())?;
    out.write(&right)?;
    out.copy(input, covers)
}

/// The description of one track, which ends with its delay in 8 bytes. Packets are not packed any more in the new file.
#[cfg(feature = "cut")]
fn single_track(input: &mut Input<'_>, tracks: Element, number: u64) -> Result<Option<Vec<u8>>> {
    let limit = tracks.place(input.size()).end;
    for entry in tracks.children(input, limit)? {
        if entry.id != TRACK {
            continue;
        }
        let fields = entry.children(input, limit)?;
        let own = fields.iter().find(|field| field.id == TRACK_NUMBER);
        if own.map(|own| own.uint(input)).transpose()? != Some(number) {
            continue;
        }
        let mut body = Vec::new();
        for field in fields {
            if matches!(field.id, CODEC_DELAY | ENCODINGS | CHECKSUM | VOID) {
                continue;
            }
            body.extend(element(field.id, field.bytes(input)?));
        }
        body.extend(element(CODEC_DELAY, &[0; size_of::<u64>()]));
        return Ok(Some(element(TRACK, &body)));
    }
    Ok(None)
}

impl SegmentWriter {
    /// Writes everything in front of the clusters.
    pub(crate) fn start(description: Description, input: &mut Input<'_>, out: &mut Output<'_>) -> Result<Self> {
        let mut writer = Self::begin(description, input, out)?;
        writer.copy_tops(input, out)?;
        Ok(writer)
    }

    fn begin(description: Description, input: &mut Input<'_>, out: &mut Output<'_>) -> Result<Self> {
        out.write(&header_of_file(description.is_webm))?;
        out.write(&id_bytes(SEGMENT))?;
        out.write(&LONG_SIZE.to_be_bytes())?;
        let segment = out.position()?;
        out.write(&[0; SEEK_HEAD_BYTES])?;
        let mut writer = Self {
            description,
            segment,
            duration: 0,
            #[cfg(feature = "cut")]
            delay: 0,
            #[cfg(feature = "cut")]
            is_part: false,
            tops: Vec::new(),
            tracks: None,
            cluster: None,
            cues: Vec::new(),
        };
        writer.write_info(input, out)?;
        Ok(writer)
    }

    fn copy_tops(&mut self, input: &mut Input<'_>, out: &mut Output<'_>) -> Result<()> {
        for element in core::mem::take(&mut self.description.elements) {
            self.copy_top(input, element, out)?;
        }
        Ok(())
    }

    /// Like [`Self::start`] for a file that has nothing but one of the tracks. Chapters are left out, because they name times of the old file.
    #[cfg(feature = "cut")]
    pub(crate) fn start_with_one(
        mut description: Description,
        number: u64,
        input: &mut Input<'_>,
        out: &mut Output<'_>,
    ) -> Result<Self> {
        let missing = || Error::damaged("the description of the tracks is missing", 0);
        let tracks = description.elements.iter().find(|element| element.id == TRACKS);
        let tracks = tracks.copied().ok_or_else(missing)?;
        description
            .elements
            .retain(|element| !matches!(element.id, TRACKS | CHAPTERS));
        description.videos.clear();
        let mut writer = Self::begin(description, input, out)?;
        writer.is_part = true;
        writer.copy_tops(input, out)?;
        let entry = single_track(input, tracks, number)?.ok_or_else(missing)?;
        let data = element(TRACKS, &entry);
        let place = out.position()?;
        writer.tops.push((TRACKS, place));
        writer.delay = place + (data.len() - size_of::<u64>()) as u64;
        out.write(&data)?;
        writer.tracks = Some((place, data));
        Ok(writer)
    }

    /// Nanoseconds at the start that are not to be played, for files with one track.
    #[cfg(feature = "cut")]
    pub(crate) fn set_delay(&self, nanoseconds: u64, out: &mut Output<'_>) -> Result<()> {
        out.overwrite(self.delay, &nanoseconds.to_be_bytes())
    }

    fn write_info(&mut self, input: &mut Input<'_>, out: &mut Output<'_>) -> Result<()> {
        const MAX_FIELD_BYTES: u64 = 1 << 16;
        const MAX_BYTES: usize = 1 << 20;
        const DURATION_BYTES: usize = size_of::<f64>();
        let mut body = uint(TIMESTAMP_SCALE, self.description.scale);
        body.extend(element(DURATION, &self.description.duration.to_be_bytes()));
        let duration = body.len() - DURATION_BYTES;
        let old = self.description.elements.iter().find(|element| element.id == INFO);
        let (mut has_muxer, mut has_writer) = (false, false);
        if let Some(info) = old.copied() {
            let limit = info.end().unwrap_or(info.body);
            for field in info.children(input, limit)? {
                let is_kept = !matches!(field.id, TIMESTAMP_SCALE | DURATION | CHECKSUM | VOID);
                let end = field.end().filter(|&end| is_kept && end <= limit);
                if let Some(end) = end.filter(|&end| end - field.start <= MAX_FIELD_BYTES)
                    && body.len() < MAX_BYTES
                {
                    has_muxer |= field.id == MUXING_APP;
                    has_writer |= field.id == WRITING_APP;
                    let len = (end - field.start) as usize;
                    body.extend(input.exactly(field.start, len, "the description of the file")?);
                }
            }
        }
        for (id, is_there) in [(MUXING_APP, has_muxer), (WRITING_APP, has_writer)] {
            if !is_there {
                body.extend(element(id, env!("CARGO_PKG_NAME").as_bytes()));
            }
        }
        let place = out.position()?;
        self.tops.push((INFO, place));
        let header = header(INFO, body.len() as u64);
        self.duration = place + (header.len() + duration) as u64;
        out.write(&header)?;
        out.write(&body)
    }

    /// Copies an element that lies beside the clusters, unless it is written anew or already there.
    pub(crate) fn copy_top(&mut self, input: &mut Input<'_>, old: Element, out: &mut Output<'_>) -> Result<()> {
        let is_known = |id| self.tops.iter().any(|&(known, _)| known == id);
        let is_new = matches!(old.id, SEEK_HEAD | CUES | INFO) || old.id == TRACKS && is_known(TRACKS);
        let Some(end) = old
            .end()
            .filter(|&end| !is_new && is_top(old.id) && end <= input.size())
        else {
            return Ok(());
        };
        self.end_cluster(input, out)?;
        let place = out.position()?;
        self.tops.push((old.id, place));
        if old.id == TRACKS && end - old.start <= MAX_TRACKS_BYTES {
            let mut data = header(old.id, end - old.body);
            data.extend(input.exactly(old.body, (end - old.body) as usize, "the description of the tracks")?);
            self.tracks = Some((place, data));
        }
        #[cfg(feature = "cut")]
        if self.is_part && old.id == TAGS && end - old.body <= MAX_TAGS_BYTES {
            let mut data = input.exactly(old.body, (end - old.body) as usize, "the tags")?.to_vec();
            if statistics::remove(&mut data) {
                out.write(&header(old.id, data.len() as u64))?;
                return out.write(&data);
            }
        }
        copy_element(input, old, end, out)
    }

    /// Changes the configuration of a track, which keeps its length.
    pub(crate) fn replace_config(&mut self, old: &[u8], new: &[u8], out: &mut Output<'_>) -> Result<()> {
        let Some((place, data)) = self.tracks.as_mut().filter(|_| old.len() == new.len()) else {
            return Ok(());
        };
        let at = memchr::memmem::find(data, old);
        let Some(field) = at.and_then(|at| data.get_mut(at..at + old.len())) else {
            return Ok(());
        };
        field.copy_from_slice(new);
        let control = Control::default();
        let mut changed = Input::new(Box::new(data.as_slice()), control);
        let end = changed.size();
        if let Some(tracks) = Element::read(&mut changed, 0..end)?
            && let Some((told, covers)) = checksums::told(&mut changed, tracks, end)?
        {
            let at = *place + covers.start - told.len() as u64;
            let right = checksums::compute(&mut changed, covers)?;
            out.overwrite(at, &right)?;
        }
        out.overwrite(*place + at.unwrap_or(0) as u64, new)
    }

    /// Room for a block at a time, given as ticks from the start of its cluster.
    fn time_in_cluster(&mut self, input: &mut Input<'_>, ticks: i64, out: &mut Output<'_>) -> Result<i16> {
        let ticks = u64::try_from(ticks).unwrap_or(0);
        let is_full = self.cluster.as_ref().is_some_and(|cluster| {
            cluster.ticks.abs_diff(ticks) > MAX_CLUSTER_TICKS
                || cluster.bytes > MAX_CLUSTER_BYTES
                || cluster.parts.len() > MAX_PARTS
        });
        if is_full {
            self.end_cluster(input, out)?;
        }
        let cluster = self.cluster.get_or_insert_with(|| Cluster {
            ticks,
            ..Cluster::default()
        });
        let time = ticks.cast_signed().saturating_sub(cluster.ticks.cast_signed());
        Ok(i16::try_from(time).unwrap_or(0))
    }

    fn push(&mut self, part: Content) {
        if let Some(cluster) = &mut self.cluster {
            cluster.bytes += part.len();
            cluster.parts.push(part);
        }
    }

    fn note_cue(&mut self, track: u64, ticks: i64, is_key: bool) {
        let is_video = self.description.videos.contains(&track);
        let is_wanted = is_video || self.description.videos.is_empty();
        if let Some(cluster) = self.cluster.as_mut().filter(|_| is_key && is_wanted)
            && (is_video || cluster.cues.is_empty())
        {
            cluster.cues.push((u64::try_from(ticks).unwrap_or(0), track));
        }
    }

    /// Copies a block of the old file with everything that belongs to it to another time.
    pub(crate) fn copy_block(
        &mut self,
        input: &mut Input<'_>,
        block: &BlockPlace,
        ticks: i64,
        out: &mut Output<'_>,
    ) -> Result<()> {
        let time = self.time_in_cluster(input, ticks, out)?;
        self.note_cue(block.track, ticks, block.is_key);
        self.push(Content::File(block.place.start..block.time_offset));
        self.push(Content::New(time.to_be_bytes().to_vec()));
        let rest = block.time_offset + size_of::<i16>() as u64;
        self.push(Content::File(rest..block.place.end));
        Ok(())
    }

    /// Writes a packet of sound in a block of its own. `discarded` are the nanoseconds of it that are not to be played.
    pub(crate) fn add(
        &mut self,
        input: &mut Input<'_>,
        (track, ticks, discarded): (u64, i64, i64),
        content: Content,
        out: &mut Output<'_>,
    ) -> Result<()> {
        const KEY: u8 = 0x80;
        let time = self.time_in_cluster(input, ticks, out)?;
        self.note_cue(track, ticks, true);
        let mut start = number(track);
        start.extend(time.to_be_bytes());
        start.push(if discarded == 0 { KEY } else { 0 });
        let bytes = start.len() as u64 + content.len();
        if discarded == 0 {
            start.splice(0..0, header(SIMPLE_BLOCK, bytes));
            self.push(Content::New(start));
            self.push(content);
        } else {
            let padding = element(DISCARD_PADDING, &discarded.to_be_bytes());
            start.splice(0..0, header(BLOCK, bytes));
            let group = start.len() as u64 + content.len() + padding.len() as u64;
            start.splice(0..0, header(BLOCK_GROUP, group));
            self.push(Content::New(start));
            self.push(content);
            self.push(Content::New(padding));
        }
        Ok(())
    }

    pub(crate) fn end_cluster(&mut self, input: &mut Input<'_>, out: &mut Output<'_>) -> Result<()> {
        const PIECE_BYTES: u64 = 1 << 16;
        let Some(cluster) = self.cluster.take().filter(|cluster| !cluster.parts.is_empty()) else {
            return Ok(());
        };
        let place = out.position()? - self.segment;
        let time = uint(TIMESTAMP, cluster.ticks);
        // `WebM` has no checksums.
        let checksum_bytes = if self.description.is_webm {
            0
        } else {
            element(CHECKSUM, &[0; CHECKSUM_BYTES]).len()
        };
        let size = checksum_bytes as u64 + time.len() as u64 + cluster.bytes;
        out.write(&header(CLUSTER, size))?;
        let checksum_place = out.position()? + (checksum_bytes - CHECKSUM_BYTES.min(checksum_bytes)) as u64;
        if checksum_bytes > 0 {
            out.write(&element(CHECKSUM, &[0; CHECKSUM_BYTES]))?;
        }
        let mut checksum = crc32fast::Hasher::new();
        checksum.update(&time);
        out.write(&time)?;
        for part in cluster.parts {
            match part {
                Content::New(data) => {
                    checksum.update(&data);
                    out.write(&data)?;
                }
                Content::File(mut place) => {
                    while place.start < place.end {
                        let len = (place.end - place.start).min(PIECE_BYTES);
                        let data = input.exactly(place.start, len as usize, "a block of packets")?;
                        checksum.update(data);
                        out.write(data)?;
                        place.start += len;
                    }
                }
            }
        }
        if checksum_bytes > 0 {
            out.overwrite(checksum_place, &checksum.finalize().to_le_bytes())?;
        }
        for (ticks, track) in cluster.cues {
            if self.cues.len() < MAX_CUES {
                self.cues.push(Cue {
                    ticks,
                    track,
                    cluster: place,
                });
            }
        }
        Ok(())
    }

    /// Writes the tables. `duration` is given in ticks.
    pub(crate) fn finish(mut self, input: &mut Input<'_>, duration: f64, out: &mut Output<'_>) -> Result<()> {
        self.end_cluster(input, out)?;
        if !self.cues.is_empty() {
            let mut table = Vec::new();
            for cue in &self.cues {
                let place = [uint(CUE_TRACK, cue.track), uint(CUE_CLUSTER_POSITION, cue.cluster)];
                let place = element(CUE_TRACK_POSITIONS, &place.concat());
                let point = [uint(CUE_TIME, cue.ticks), place].concat();
                table.extend(element(CUE_POINT, &point));
            }
            self.tops.push((CUES, out.position()?));
            out.write(&element(CUES, &table))?;
        }
        let end = out.position()?;
        self.write_seek_head(out)?;
        out.overwrite(self.duration, &duration.to_be_bytes())?;
        let size = LONG_SIZE | (end - self.segment);
        out.overwrite(self.segment - size_of::<u64>() as u64, &size.to_be_bytes())
    }

    fn write_seek_head(&self, out: &mut Output<'_>) -> Result<()> {
        /// Of an empty element with a size of 2 bytes, which is the filling.
        const FILLING_HEADER: usize = 3;
        let mut entries = Vec::new();
        for (index, &(id, place)) in self.tops.iter().enumerate() {
            let is_first = self.tops.iter().position(|&(other, _)| other == id) == Some(index);
            if is_first {
                let fields = [
                    element(SEEK_ID, &id_bytes(id)),
                    uint(SEEK_POSITION, place - self.segment),
                ];
                entries.extend(element(SEEK, &fields.concat()));
            }
        }
        let mut data = element(SEEK_HEAD, &entries);
        let left = SEEK_HEAD_BYTES
            .checked_sub(data.len() + FILLING_HEADER)
            .ok_or_else(|| Error::unsupported("more kinds of elements than there are"))?;
        let marked = 1 << 14 | left as u16;
        data.push(VOID as u8);
        data.extend(marked.to_be_bytes());
        data.resize(SEEK_HEAD_BYTES, 0);
        out.overwrite(self.segment, &data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_short_and_never_unknown() {
        assert_eq!(header(0xa3, 126), [0xa3, 0xfe]);
        assert_eq!(header(0xa3, 127), [0xa3, 0x40, 0x7f]);
        assert_eq!(header(0x4489, 0x3fff), [0x44, 0x89, 0x20, 0x3f, 0xff]);
        assert_eq!(uint(0xe7, 0), [0xe7, 0x81, 0]);
        assert_eq!(uint(0xe7, 0x100), [0xe7, 0x82, 1, 0]);
    }
}
