//! Writing a Matroska file again: blocks and everything that describes the tracks are copied, sizes and cues are new.

use std::collections::BTreeMap;

use super::{
    MkvDemuxer,
    element::{Children, Element, id},
    head::belongs,
    tracks::MkvTrack,
};
use crate::{
    containers::{
        output::Output,
        rewrite::{BoxedWriter, Changes, Details, NewPacket, NewVideo, Rewrite, Writer},
    },
    error::{Error, Result},
    media::TimeBase,
};

/// Marks a size that takes eight bytes.
const SIZE_MARKER: u64 = 1 << 56;
/// `EBMLVersion` and `EBMLReadVersion` 1, `DocType` matroska, `DocTypeVersion` 4, `DocTypeReadVersion` 2.
pub(super) const DEFAULT_HEADER: &[u8] =
    b"\x1A\x45\xDF\xA3\x9B\x42\x86\x81\x01\x42\xF7\x81\x01\x42\x82\x88matroska\x42\x87\x81\x04\x42\x85\x81\x02";
const WEBM_CODECS: [&str; 3] = ["V_VP8", "V_VP9", "V_AV1"];
/// Entries of the cues, at least this many seconds apart.
const CUE_SPACING: f64 = 1.0;
/// Seconds that the last frames may be shown after the last time stamp.
const LONGEST_LAST_FRAME: f64 = 1.0;

struct Cue {
    time: u64,
    track: u32,
    /// Offset of the cluster from the first one.
    cluster: u64,
}

fn write_id(out: &mut Vec<u8>, id: u32) {
    let skipped = id.leading_zeros() as usize / 8;
    out.extend(id.to_be_bytes().into_iter().skip(skipped));
}

fn write_header(out: &mut Vec<u8>, id: u32, size: u64) {
    write_id(out, id);
    out.extend_from_slice(&(size | SIZE_MARKER).to_be_bytes());
}

pub(super) fn write_element(out: &mut Vec<u8>, id: u32, payload: &[u8]) {
    write_header(out, id, payload.len() as u64);
    out.extend_from_slice(payload);
}

/// Always takes the same number of bytes.
pub(super) fn write_unsigned(out: &mut Vec<u8>, id: u32, value: u64) {
    write_element(out, id, &value.to_be_bytes());
}

fn write_cues(cues: &[Cue], first_cluster: u64) -> Vec<u8> {
    let mut points = Vec::new();
    for cue in cues {
        let mut positions = Vec::new();
        write_unsigned(&mut positions, id::CUE_TRACK, u64::from(cue.track));
        write_unsigned(&mut positions, id::CUE_CLUSTER_POSITION, first_cluster + cue.cluster);
        let mut point = Vec::new();
        write_unsigned(&mut point, id::CUE_TIME, cue.time);
        write_element(&mut point, id::CUE_TRACK_POSITIONS, &positions);
        write_element(&mut points, id::CUE_POINT, &point);
    }
    let mut out = Vec::new();
    if !cues.is_empty() {
        write_element(&mut out, id::CUES, &points);
    }
    out
}

struct OpenCluster<'a> {
    time: i64,
    blocks: Output<'a>,
}

/// Clusters of the new file.
struct Clusters<'a> {
    input: &'a [u8],
    output: Output<'a>,
    current: Option<OpenCluster<'a>>,
}

impl<'a> Clusters<'a> {
    fn finish_cluster(&mut self) {
        let Some(cluster) = self.current.take() else { return };
        if cluster.blocks.is_empty() {
            return;
        }
        let mut header = Vec::new();
        let mut time = Vec::new();
        write_unsigned(&mut time, id::TIMESTAMP, u64::try_from(cluster.time).unwrap_or(0));
        write_header(&mut header, id::CLUSTER, time.len() as u64 + cluster.blocks.len());
        header.extend(time);
        self.output.push(&header);
        self.output.append(cluster.blocks);
    }

    /// The cluster for a block of this time, a new one if it `starts` one, with its offset and the time in it.
    fn cluster_for(&mut self, time: i64, starts: bool) -> (&mut Output<'a>, u64, i16) {
        /// No player has to read more than this to reach a block.
        const MOST_BYTES: u64 = 5 << 20;
        let relative = |cluster: &OpenCluster<'_>| i16::try_from(time.saturating_sub(cluster.time)).ok();
        let is_over = |cluster: &OpenCluster<'_>| {
            starts && !cluster.blocks.is_empty() || cluster.blocks.len() > MOST_BYTES || relative(cluster).is_none()
        };
        if self.current.as_ref().is_some_and(is_over) {
            self.finish_cluster();
        }
        let offset = self.output.len();
        let cluster = self.current.get_or_insert_with(|| OpenCluster {
            time,
            blocks: Output::new(self.input),
        });
        let relative = relative(cluster).unwrap_or(0);
        (&mut cluster.blocks, offset, relative)
    }
}

struct MkvWriter<'a> {
    source: MkvDemuxer<'a>,
    changes: Changes,
    base: TimeBase,
    clusters: Clusters<'a>,
    cues: Vec<Cue>,
    /// The track that seeks go by.
    cue_track: Option<u32>,
    /// Ticks until the last packet begins.
    last_time: i64,
    /// Ticks until the last one is over, as far as something tells its length.
    last_end: i64,
    /// Those of the packet written last in each track.
    times: BTreeMap<u32, i64>,
    video: Option<NewVideo>,
    /// Ticks added to the times of sound that begins before the start of the file, see [`Self::delay_of`].
    delays: BTreeMap<u32, i64>,
}

impl MkvWriter<'_> {
    /// A file cannot hold times before its start, but can say what has to be taken off all of a track.
    fn delay_of(&mut self, packet: &NewPacket<'_>) -> i64 {
        let track = self.source.track(packet.track);
        let known = track.map_or(0, |track| track.delay);
        if known != 0 || track.is_some_and(|track| track.info.video().is_some()) {
            return known;
        }
        let early = packet.pts.map_or(0, |pts| pts.saturating_neg().max(0));
        *self.delays.entry(packet.track).or_insert(early)
    }
}

fn track_number(track: u32) -> Vec<u8> {
    // four bytes are enough for all numbers that the demuxer accepts but the largest ones, which take five
    let value = u64::from(track);
    let length = (1..=8).find(|length| value < (1 << (7 * length)) - 1).unwrap_or(8);
    let marked = value | 1 << (7 * length);
    marked.to_be_bytes().into_iter().skip(8 - length).collect()
}

impl<'a> Writer<'a> for MkvWriter<'a> {
    fn add(&mut self, packet: NewPacket<'a>) -> Result<()> {
        const KEY: u8 = 0x80;
        let is_leading = Some(packet.track) == self.cue_track;
        let delay = self.delay_of(&packet);
        let time = packet.pts.unwrap_or(0).saturating_add(delay).max(0);
        self.last_time = self.last_time.max(time);
        let length = packet
            .pts
            .zip(packet.details.end)
            .map(|(start, end)| end.saturating_sub(start));
        let length = length
            .or_else(|| self.source.length_of_packet(packet.track))
            .unwrap_or(0);
        self.last_end = self.last_end.max(time.saturating_add(length));
        let last_cue = self.cues.last().map(|cue| cue.time.cast_signed());
        let is_due = last_cue.is_none_or(|last| self.base.seconds(time.saturating_sub(last)) >= CUE_SPACING);
        let is_cue = is_leading && packet.key && is_due;
        let (blocks, cluster, relative) = self.clusters.cluster_for(time, is_cue);
        if is_cue {
            self.cues.push(Cue {
                time: time.cast_unsigned(),
                track: packet.track,
                cluster,
            });
        }
        let mut extras = packet.details.extras;
        if let Some((start, end)) = packet.pts.zip(packet.details.end) {
            let length = end.saturating_sub(start).max(0).cast_unsigned();
            write_unsigned(&mut extras, id::BLOCK_DURATION, length);
        }
        let before = self.times.insert(packet.track, time).unwrap_or(time);
        let refers = || {
            Children::of(&extras)
                .flatten()
                .any(|child| child.id == id::REFERENCE_BLOCK)
        };
        if !packet.key && !extras.is_empty() && !refers() {
            // a group that names no other block is taken for a key picture
            write_element(&mut extras, id::REFERENCE_BLOCK, &(before - time).to_be_bytes());
        }
        let mut head = track_number(packet.track);
        head.extend(relative.to_be_bytes());
        head.push(if packet.key && extras.is_empty() { KEY } else { 0 });
        let size = (head.len() + packet.data.len()) as u64;
        let mut start = Vec::new();
        if extras.is_empty() {
            write_header(&mut start, id::SIMPLE_BLOCK, size);
        } else {
            let mut block = Vec::new();
            write_header(&mut block, id::BLOCK, size);
            write_header(
                &mut start,
                id::BLOCK_GROUP,
                block.len() as u64 + size + extras.len() as u64,
            );
            start.extend(block);
        }
        start.extend(head);
        blocks.push(&start);
        blocks.add(packet.data);
        blocks.push(&extras);
        Ok(())
    }

    #[cfg(feature = "convert")]
    fn spill(&mut self, spill: &std::sync::Arc<crate::containers::output::Spill>) -> Result<()> {
        self.clusters.output.spill(spill)
    }

    fn finish(mut self: Box<Self>) -> Result<Output<'a>> {
        self.clusters.finish_cluster();
        // a length of nothing is none
        let measured = self.last_time.max(1) as f64;
        let ticks = |seconds: f64| seconds * f64::from(self.base.denominator) / f64::from(self.base.numerator.max(1));
        let stated = self.source.info.duration.map(|duration| duration.as_secs_f64());
        let longest = measured + ticks(LONGEST_LAST_FRAME);
        // a longer one is what the program of an unfinished recording expected
        let stated = stated.map(ticks).filter(|&stated| stated <= longest);
        let wanted = self.changes.duration().map(ticks).or(stated);
        let wanted = wanted.filter(|&wanted| wanted >= measured);
        let duration = wanted.unwrap_or(self.last_end as f64).clamp(measured, longest);
        let mut head = Vec::new();
        self.source.write_info(&mut head, duration);
        self.source
            .copy_tracks(&mut head, &self.changes, self.video.as_ref(), &self.delays);
        self.source.copy_chapters(&mut head, &self.changes);
        self.source.copy_tags(&mut head);
        self.source
            .copy_top_level(&mut head, id::ATTACHMENTS, |_, _| Some(Vec::new()));
        let first_cluster = head.len() + write_cues(&self.cues, 0).len();
        head.extend(write_cues(&self.cues, first_cluster as u64));

        let mut output = Output::new(self.source.data);
        let old_header = self.source.header();
        // WebM allows only a few codecs
        let is_webm = memchr::memmem::find(old_header, b"webm").is_some();
        let fits = |video: &NewVideo| WEBM_CODECS.contains(&video.matroska_id);
        let header = if is_webm && !self.video.as_ref().is_none_or(fits) {
            DEFAULT_HEADER
        } else {
            old_header
        };
        output.push(header);
        let mut segment = Vec::new();
        write_header(
            &mut segment,
            id::SEGMENT,
            head.len() as u64 + self.clusters.output.len(),
        );
        output.push(&segment);
        output.push(&head);
        output.append(self.clusters.output);
        Ok(output)
    }
}

impl<'a> Rewrite<'a> for MkvDemuxer<'a> {
    #[cfg(feature = "edit")]
    fn begin_at(&mut self, begin: crate::containers::rewrite::Begin) -> Result<bool> {
        crate::containers::Demuxer::seek(self, begin.track, begin.pts)?;
        self.selected = None;
        Ok(true)
    }

    fn writer(&self, changes: &Changes) -> Result<BoxedWriter<'a>> {
        Ok(Box::new(self.new_writer(changes)?))
    }

    #[cfg(feature = "convert")]
    fn writer_with(&self, changes: &Changes, video: &NewVideo) -> Result<BoxedWriter<'a>> {
        Ok(Box::new(MkvWriter {
            video: Some(video.clone()),
            ..self.new_writer(changes)?
        }))
    }

    #[cfg(feature = "repair")]
    fn is_last_damaged(&self) -> bool {
        self.gap.is_last_behind
    }

    /// What a group says about its block.
    fn last_details(&self) -> Details {
        let Some(group) = self.last_group else {
            return Details::default();
        };
        let mut details = Details::default();
        let payload = self.payload_in_cluster(&group);
        for child in Children::of(&payload).map_while(Result::ok) {
            if child.id == id::BLOCK_DURATION {
                let start = self.last_time;
                let length = child
                    .unsigned(&payload)
                    .and_then(|duration| i64::try_from(duration).ok());
                details.end = length.map(|length| start.saturating_add(length));
            }
            if !matches!(child.id, id::BLOCK | id::BLOCK_DURATION | id::CRC32 | id::VOID) {
                write_element(&mut details.extras, child.id, child.payload(&payload));
            }
        }
        details
    }

    #[cfg(feature = "convert")]
    fn sound_settings(&self, track: u32) -> Option<crate::containers::convert::SoundSettings> {
        self.settings_of_sound(track)
    }

    #[cfg(feature = "convert")]
    fn text_format(&self, track: u32) -> Option<crate::containers::convert::TextFormat> {
        self.text_format_of(track)
    }

    #[cfg(feature = "convert")]
    fn label(&self, track: u32) -> crate::containers::convert::Label {
        self.label_of(track)
    }

    #[cfg(feature = "convert")]
    fn story(&self) -> crate::containers::convert::Story {
        self.own_story()
    }

    #[cfg(feature = "edit")]
    fn abilities(&self, track: u32) -> crate::containers::rewrite::Abilities {
        use crate::containers::rewrite::Abilities;

        Abilities {
            first_time: -self.track(track).map_or(0, |track| track.delay),
            ..Abilities::default()
        }
    }
}

impl<'a> MkvDemuxer<'a> {
    fn new_writer(&self, changes: &Changes) -> Result<MkvWriter<'a>> {
        let base = self
            .tracks
            .first()
            .map(|track| track.info.time_base)
            .ok_or(Error::Malformed {
                what: "Matroska file: no tracks",
                offset: self.segment.start as u64,
            })?;
        let kept = || self.tracks.iter().filter(|track| changes.keeps(track.info.id));
        let cue_track = kept().find(|track| track.info.video().is_some()).or(kept().next());
        Ok(MkvWriter {
            source: self.clone(),
            changes: changes.clone(),
            base,
            clusters: Clusters {
                input: self.data,
                output: Output::new(self.data),
                current: None,
            },
            cues: Vec::new(),
            cue_track: cue_track.map(|track| track.info.id),
            last_time: 0,
            last_end: 0,
            times: BTreeMap::new(),
            video: None,
            delays: BTreeMap::new(),
        })
    }

    /// Ticks for which a track says that every picture or frame of sound is shown.
    fn length_of_packet(&self, track: u32) -> Option<i64> {
        let info = &self.track(track)?.info;
        let seconds = info.nominal_frame_rate?.recip();
        Some((seconds / info.time_base.seconds(1)).round() as i64)
    }

    /// The description of the segment with a new duration in ticks.
    fn write_info(&self, out: &mut Vec<u8>, duration: f64) {
        let Some(info) = self.find_top_level(id::INFO) else {
            return;
        };
        let mut payload = Vec::new();
        for child in info.children(self.bytes_at(info.offset)).flatten() {
            let is_replaced = matches!(child.id, id::DURATION | id::CRC32 | id::VOID);
            if !is_replaced && belongs(child.id, id::INFO) {
                write_element(&mut payload, child.id, child.payload(self.bytes_at(info.offset)));
            }
        }
        write_element(&mut payload, id::DURATION, &duration.to_be_bytes());
        write_element(out, id::INFO, &payload);
    }

    pub(super) fn track(&self, number: u32) -> Option<&MkvTrack<'a>> {
        self.tracks.iter().find(|track| track.info.id == number)
    }

    fn header(&self) -> &'a [u8] {
        let bytes = self.bytes_at(0);
        let header = Element::read(bytes, 0).ok().filter(|header| header.id == id::EBML);
        header
            .and_then(|header| bytes.get(..header.end?))
            .unwrap_or(DEFAULT_HEADER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cancel, Limits, containers::Demuxer};

    #[test]
    fn written_headers_read_back() {
        let mut out = Vec::new();
        write_unsigned(&mut out, id::CUE_TIME, 77);
        write_unsigned(&mut out, id::TIMESTAMP_SCALE, 5);
        let first = Element::read(&out, 0).unwrap();
        assert_eq!((first.id, first.unsigned(&out)), (id::CUE_TIME, Some(77)));
        let second = Element::read(&out, first.end.unwrap()).unwrap();
        assert_eq!((second.id, second.unsigned(&out)), (id::TIMESTAMP_SCALE, Some(5)));
        assert_eq!(second.end, Some(out.len()));
        let header = Element::read(DEFAULT_HEADER, 0).unwrap();
        assert_eq!((header.id, header.end), (id::EBML, Some(DEFAULT_HEADER.len())));
    }

    #[test]
    fn numbers_of_tracks_have_a_length_of_their_own() {
        for number in [1, 126, 127, 128, 16_382, 16_383, u32::MAX] {
            let bytes = track_number(number);
            let read = super::super::element::read_size(&bytes);
            assert_eq!(read, Some((u64::from(number), bytes.len())));
        }
        assert_eq!(track_number(1), [0x81]);
    }

    #[test]
    fn size_of_cues_does_not_depend_on_positions() {
        let cues = [Cue {
            time: 1,
            track: 1,
            cluster: 5,
        }];
        assert_eq!(write_cues(&cues, 0).len(), write_cues(&cues, 1 << 40).len());
    }

    #[test]
    fn a_seek_goes_behind_clusters_without_a_key_picture() {
        const VP8: &[u8] = b"V_VP8";
        /// Time of the cluster and whether its only picture is a key picture.
        const CLUSTERS: [(u8, bool); 6] = [
            (0, true),
            (10, false),
            (20, false),
            (30, false),
            (40, true),
            (50, false),
        ];

        let mut entry = Vec::new();
        write_unsigned(&mut entry, id::TRACK_NUMBER, 1);
        write_unsigned(&mut entry, id::TRACK_TYPE, 1);
        write_element(&mut entry, id::CODEC_ID, VP8);
        let mut tracks = Vec::new();
        write_element(&mut tracks, id::TRACK_ENTRY, &entry);
        let mut segment = Vec::new();
        write_element(&mut segment, id::TRACKS, &tracks);
        let first_cluster = segment.len() as u64;
        let mut cues = Vec::new();
        for (time, is_key) in CLUSTERS {
            cues.push(Cue {
                time: time.into(),
                track: 1,
                cluster: segment.len() as u64 - first_cluster,
            });
            let mut cluster = Vec::new();
            write_unsigned(&mut cluster, id::TIMESTAMP, time.into());
            let flags = if is_key { 0x80 } else { 0 };
            write_element(&mut cluster, id::SIMPLE_BLOCK, &[0x81, 0, 0, flags, time]);
            write_element(&mut segment, id::CLUSTER, &cluster);
        }
        segment.extend(write_cues(&cues, first_cluster));
        let mut file = DEFAULT_HEADER.to_vec();
        write_element(&mut file, id::SEGMENT, &segment);

        let mut demuxer = MkvDemuxer::new(&file, Limits::default(), &Cancel::default()).unwrap();
        for (wanted, key) in [(0, 0), (15, 0), (39, 0), (40, 40), (55, 40)] {
            demuxer.seek(1, wanted).unwrap();
            let packet = demuxer.next_packet().unwrap().unwrap();
            assert_eq!(packet.pts, Some(key), "for {wanted}");
        }
    }
}
