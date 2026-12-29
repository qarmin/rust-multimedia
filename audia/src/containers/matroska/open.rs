//! Reads what precedes the clusters. Damage in it is passed over as long as the tracks are described.

use alloc::{collections::VecDeque, vec, vec::Vec};
use core::ops::Range;

use super::{
    Clock, Head, MatroskaDemuxer, STREAM_REACH, Steps, Stream, Walk, checksums,
    cues::FAR_BYTES,
    ebml::Element,
    ids::{
        CHECKSUM, CLUSTER, CODEC_PRIVATE, CUES, DOC_TYPE, DOC_TYPE_EXTENSION, DOC_TYPE_READ_VERSION, DOC_TYPE_VERSION,
        DURATION, EBML, EBML_MAX_ID_BYTES, EBML_MAX_SIZE_BYTES, EBML_READ_VERSION, EBML_VERSION, INFO, SEEK_HEAD,
        SEGMENT, TIMESTAMP_SCALE, TOP, TRACKS, VOID, is_harmless, is_in_cluster, is_top,
    },
    missing_behind,
    tracks::{self, Others, SoundTrack},
};
use crate::{
    control::Stage,
    error::{Error, Result},
    input::Input,
    problem::{Problem, Problems},
};

/// Nanoseconds of a tick when the file does not tell.
pub(super) const DEFAULT_SCALE: u64 = 1_000_000;
/// Far more than the header of any file has.
const MAX_HEADER_BYTES: usize = 1 << 13;
const WEBM: &[u8] = b"webm";

/// Like [`Element::read`], but damage is nothing.
fn try_read(input: &mut Input<'_>, place: Range<u64>) -> Result<Option<Element>> {
    match Element::read(input, place) {
        Err(error) if error.is_damage() => Ok(None),
        result => result,
    }
}

/// The header of the file.
#[derive(Debug, Default)]
struct Header {
    end: u64,
    is_right: bool,
    is_webm: bool,
}

impl Header {
    fn read(input: &mut Input<'_>, start: u64) -> Result<Self> {
        const NAMES: [&[u8]; 2] = [b"matroska", WEBM];
        let size = input.size();
        let element = try_read(input, start..size)?.filter(|element| element.id == EBML);
        let Some((element, end)) = element.and_then(|element| Some((element, element.end()?))) else {
            return Ok(Self::default());
        };
        if end - start > MAX_HEADER_BYTES as u64 {
            return Ok(Self::default());
        }
        let mut header = Self {
            end,
            is_right: true,
            is_webm: false,
        };
        let mut has_name = false;
        for field in element.children(input, end)? {
            if field.end().is_none_or(|field| field > end) {
                header.is_right = false;
                break;
            }
            header.is_right &= match field.id {
                DOC_TYPE => {
                    let name = field.bytes(input)?;
                    let name = name.split(|&byte| byte == 0).next().unwrap_or_default();
                    header.is_webm = name == WEBM;
                    has_name = NAMES.contains(&name);
                    has_name
                }
                EBML_VERSION | EBML_READ_VERSION => field.uint(input)? == 1,
                EBML_MAX_ID_BYTES => field.uint(input)? == 4,
                EBML_MAX_SIZE_BYTES => (1..=8).contains(&field.uint(input)?),
                id => matches!(
                    id,
                    DOC_TYPE_VERSION | DOC_TYPE_READ_VERSION | DOC_TYPE_EXTENSION | CHECKSUM | VOID
                ),
            };
        }
        header.is_right &= has_name;
        Ok(header)
    }
}

/// Finds the segment, whose size may be missing when only its place was found.
fn find_segment(input: &mut Input<'_>, start: u64, header: &Header) -> Result<Option<(Element, bool)>> {
    let size = input.size();
    let mut position = header.end;
    while position > start
        && let Some(element) = try_read(input, position..size)?
    {
        match (element.id, element.end()) {
            (SEGMENT, _) => return Ok(Some((element, true))),
            (VOID, Some(end)) => position = end,
            _ => break,
        }
    }
    let data = input.up_to(start, MAX_HEADER_BYTES)?;
    if let Some(place) = memchr::memmem::find(data, &SEGMENT.to_be_bytes()) {
        let place = start + place as u64;
        if let Some(element) = try_read(input, place..size)? {
            return Ok(Some((element, false)));
        }
    }
    // Its identifier or size is damaged, but what lies in it may be good.
    let first = find_top(input, start..size.min(start + MAX_HEADER_BYTES as u64), size)?;
    Ok(first.map(|first| {
        let segment = Element {
            id: SEGMENT,
            start: first,
            body: first,
            size: None,
        };
        (segment, false)
    }))
}

/// Finds the next element that lies directly in a segment.
fn find_top(input: &mut Input<'_>, part: Range<u64>, end: u64) -> Result<Option<u64>> {
    const PIECE_BYTES: u64 = 1 << 12;
    /// All of them and the cluster begin with it.
    const HIGH: Range<u8> = 0x10..0x20;
    const ID_BYTES: usize = 4;
    let mut position = part.start;
    while position < part.end {
        input.control().report_in(Stage::Opening, position, end);
        let piece = PIECE_BYTES.min(part.end - position);
        let data = input.up_to(position, piece as usize + ID_BYTES)?;
        if data.is_empty() {
            break;
        }
        let mut places = Vec::new();
        for (place, bytes) in data.windows(ID_BYTES).enumerate() {
            if let [first, ..] = bytes
                && HIGH.contains(first)
            {
                let id = bytes.iter().fold(0, |id, &byte| id << 8 | u32::from(byte));
                if id == CLUSTER || TOP.contains(&id) {
                    places.push(position + place as u64);
                }
            }
        }
        for place in places {
            if is_top_at(input, place, end)? {
                return Ok(Some(place));
            }
        }
        position += piece;
    }
    Ok(None)
}

/// Whether an element that lies directly in a segment is at a place, with something sensible in or behind it. The names of such elements are also in the table at the start of the segment.
fn is_top_at(input: &mut Input<'_>, place: u64, end: u64) -> Result<bool> {
    let Some(element) = try_read(input, place..end)? else {
        return Ok(false);
    };
    if element.id == CLUSTER {
        let first = try_read(input, element.body..end)?;
        return Ok(first.is_some_and(|first| is_in_cluster(first.id)));
    }
    let Some(element_end) = element.end().filter(|&element_end| element_end <= end) else {
        return Ok(false);
    };
    if input.is_endless() && element_end - place > STREAM_REACH {
        return Ok(false);
    }
    let next = try_read(input, element_end..end)?;
    let has_next = next.is_some_and(|next| next.id == CLUSTER || is_harmless(next.id));
    Ok(is_top(element.id) && (element_end == end || has_next))
}

/// Where the last entry or the configuration in it ends.
fn furthest(input: &mut Input<'_>, entries: &[Element], end: u64) -> Result<Option<u64>> {
    let Some(entry) = entries.last() else {
        return Ok(None);
    };
    let fields = entry.children(input, end)?;
    let config = fields.iter().rfind(|field| field.id == CODEC_PRIVATE);
    let ends = [entry.end(), config.and_then(Element::end)];
    Ok(ends.into_iter().flatten().filter(|&last| last <= end).max())
}

/// Where the clusters end, as far as the table at the start of the segment tells what is behind them.
fn end_of_clusters(input: &mut Input<'_>, head: &[Element], segment: u64, clusters: Range<u64>) -> Result<u64> {
    let mut end = clusters.end;
    for table in head.iter().filter(|element| element.id == SEEK_HEAD) {
        let places = table.places(input, segment, clusters.start)?;
        end = places
            .into_iter()
            .filter(|&place| place > clusters.start)
            .fold(end, u64::min);
    }
    Ok(end)
}

impl<'a> MatroskaDemuxer<'a> {
    pub(crate) fn open(mut input: Input<'a>, start: u64) -> Result<Self> {
        let size = input.size();
        let is_stream = input.is_endless();
        let mut problems = Problems::default();
        let mut push = |what, offset| {
            let error = Error::damaged(what, offset);
            problems.push(Problem::of_container(&error));
        };
        let header = Header::read(&mut input, start)?;
        let Some((segment, is_in_place)) = find_segment(&mut input, start, &header)? else {
            return Err(if size - start < MAX_HEADER_BYTES as u64 {
                Error::truncated("the file ends before the sound", size)
            } else {
                Error::damaged("the segment of the file is missing", start)
            });
        };
        if !header.is_right || !is_in_place {
            push("the header of the file is damaged", start);
        }
        let told_end = segment.end().unwrap_or(size);
        let mut end = told_end.min(size);

        let mut scale = DEFAULT_SCALE;
        let mut head = Head {
            is_webm: header.is_webm,
            has_size: segment.end().is_some(),
            ..Head::default()
        };
        let mut described = None;
        let mut first_cluster = None;
        let mut position = segment.body;
        let mut last = position;
        while described.is_none() || first_cluster.is_none() {
            input.control().cancel.check()?;
            let element = try_read(&mut input, position..end)?.filter(|element| {
                let is_known = element.id == CLUSTER || is_harmless(element.id);
                is_known && (element.id == CLUSTER || element.end().is_some_and(|element| element <= end))
            });
            // The end of a stream may just have been found.
            let size = input.size();
            end = end.min(size);
            let Some(mut element) = element else {
                let is_too_short = described.is_none() && end < size;
                if position >= end && !is_too_short {
                    break;
                }
                if is_too_short {
                    push("the segment is longer than the file tells", end);
                    end = size;
                    continue;
                }
                push("an element in front of the sound is damaged", position);
                // The size of the last good one may be wrong.
                let from = if last == position { position } else { last };
                match find_top(&mut input, from + 1..end, end)? {
                    Some(place) => (position, last) = (place, place),
                    None => break,
                }
                continue;
            };
            last = position;
            let is_right = if is_top(element.id) {
                checksums::is_right(&mut input, element, element.place(end).end)? != Some(false)
            } else {
                true
            };
            if !is_right {
                push("wrong checksum of an element in front of the sound", element.start);
            }
            match element.id {
                INFO => {
                    for field in element.children(&mut input, end)? {
                        match field.id {
                            // A wrong one would move all sound, and nearly all files have the usual one.
                            TIMESTAMP_SCALE if is_right => scale = field.uint(&mut input)?.max(1),
                            DURATION => (head.duration, head.has_duration) = (field.float(&mut input)?, true),
                            _ => {}
                        }
                    }
                }
                TRACKS if described.is_none() => {
                    described = Some(tracks::read(&mut input, element, end)?);
                    let entries = element.children(&mut input, end)?;
                    let last = furthest(&mut input, &entries, end)?;
                    if let Some(last) = last.filter(|&last| element.end().is_some_and(|told| told < last)) {
                        push("the description of the tracks is longer than it tells", element.start);
                        element.size = Some(last - element.body);
                    }
                }
                CUES => head.has_cues = true,
                CLUSTER if first_cluster.is_none() => first_cluster = Some(element.start),
                _ => {}
            }
            if first_cluster.is_none() || element.id == TRACKS {
                head.elements.push(element);
            }
            position = match element.end() {
                Some(end) => end,
                None => break,
            };
        }
        let size = input.size();
        end = end.min(size);
        let missing = missing_behind(told_end, size);
        let (sound, others) = described.ok_or_else(|| {
            let what = "the description of the tracks is missing";
            if missing > 0 {
                Error::truncated(what, size)
            } else {
                Error::damaged(what, segment.start)
            }
        })?;
        if sound.is_empty() {
            return Err(Error::unsupported("the file has no track of sound"));
        }
        let Others { are_there, videos } = others;
        head.videos = videos;
        let nanoseconds = (head.duration * scale as f64) as i128;
        let mut tracks = Vec::new();
        let mut streams = Vec::new();
        let mut clocks = Vec::new();
        for SoundTrack {
            mut track,
            number,
            delay,
            packing,
            timing,
        } in sound
        {
            let mut stream = Stream {
                number,
                sample_rate: track.sample_rate,
                packing,
                delay: 0,
                told_delay: delay.into(),
                origin: None,
                factor: 1,
            };
            track.samples = stream.start(nanoseconds);
            tracks.push(track);
            streams.push(stream);
            clocks.push(Clock {
                timing,
                next: None,
                reached: i64::MIN,
                is_new: false,
                steps: Steps::Unknown,
                told: None,
                told_step: 0,
            });
        }
        if let ([track], false, Some(start)) = (&mut tracks[..], are_there, first_cluster) {
            let end = end_of_clusters(&mut input, &head.elements, segment.body, start..end)?;
            track.coded_bytes = (end < u64::MAX).then(|| end - start);
        }
        let walk = Walk {
            position: first_cluster.unwrap_or(end),
            cluster_end: None,
            told_end: None,
            last: None,
            recovered: 0,
            cluster_time: 0,
            is_time_new: false,
            has_told_time: false,
            compared: 0,
            frames: VecDeque::new(),
            clocks,
            is_counted: true,
        };
        #[cfg_attr(
            not(any(feature = "aac", feature = "ac3", feature = "mp3", feature = "wavpack")),
            expect(unused_mut, reason = "only the packets of some codecs tell more")
        )]
        let mut demuxer = Self {
            input,
            tracks,
            streams,
            index: vec![walk.clone()],
            walk,
            cues: None,
            far: FAR_BYTES,
            scale,
            segment: segment.body,
            end,
            missing,
            is_stream,
            is_only_sound: !are_there,
            checked: 0,
            problems,
            head,
            #[cfg(feature = "repair")]
            undescribed: Vec::new(),
            has_lost_bytes: false,
            unpacked: None,
        };
        #[cfg(any(feature = "aac", feature = "ac3", feature = "mp3"))]
        super::super::correction::correct_tracks(&mut demuxer)?;
        #[cfg(feature = "wavpack")]
        demuxer.describe_wavpack()?;
        Ok(demuxer)
    }
}
