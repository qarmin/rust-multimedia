//! Writing an FLV file again: the bodies of tags are copied, times and the numbers of the script tag are new.

use std::{borrow::Cow, collections::BTreeMap};

#[cfg(feature = "convert")]
use super::tracks::settings_of_mark;
use super::{
    FILE_HEADER, FlvDemuxer, SIGNATURE,
    tag::{AUDIO_TRACKS, FOURCC_END, SCRIPT, TAG_HEADER, TAIL, TRACK_END, Tag, VIDEO, VIDEO_TRACKS},
    tracks::metadata,
};
use crate::{
    containers::{
        output::Output,
        rewrite::{BoxedWriter, Changes, Details, NewPacket, Rewrite, RisingTimes, Writer},
    },
    error::{Error, Result},
};

const NUMBER: u8 = 0;
const BOOLEAN: u8 = 1;
const STRING: u8 = 2;
const OBJECT: u8 = 3;
const EMPTY: [u8; 2] = [5, 6];
const LIST: u8 = 8;
const END: u8 = 9;
const ARRAY: u8 = 10;
const DATE: u8 = 11;
const LONG_STRING: u8 = 12;
const DEEPEST: usize = 16;
/// Values that are wrong in a file with other packets: sizes, and places in the file.
const OUTDATED: [&[u8]; 10] = [
    b"filesize",
    b"datasize",
    b"videosize",
    b"audiosize",
    b"lasttimestamp",
    b"lastkeyframetimestamp",
    b"lastkeyframelocation",
    b"keyframes",
    b"hasKeyframes",
    // room for them that GStreamer leaves, and over which ffmpeg does not get
    b"gstfiller",
];
const DURATION_NAME: &str = "duration";
const MILLISECONDS: f64 = 1000.0;
/// Longer steps are pauses of the recording.
const LONGEST_STEP: i64 = 1000;
/// Seconds that the last picture may stay.
const LONGEST_LAST_FRAME: f64 = 1.0;

/// Bytes of a value of AMF 0.
fn value_length(data: &[u8], depth: usize) -> Option<usize> {
    let short = |at: usize| Some(usize::from(u16::from_be_bytes(*data.get(at..)?.first_chunk()?)));
    let long = |at: usize| Some(u32::from_be_bytes(*data.get(at..)?.first_chunk()?) as usize);
    let kind = *data.first()?;
    let length = match kind {
        NUMBER => 1 + size_of::<f64>(),
        BOOLEAN => 2,
        STRING => 3 + short(1)?,
        LONG_STRING => 5 + long(1)?,
        DATE => 1 + size_of::<f64>() + 2,
        OBJECT => 1 + pairs(data.get(1..)?, depth)?.1,
        LIST => 5 + pairs(data.get(5..)?, depth)?.1,
        ARRAY if depth < DEEPEST => {
            let mut at = 5;
            for _ in 0..long(1)? {
                at += value_length(data.get(at..)?, depth + 1)?;
            }
            at
        }
        _ if EMPTY.contains(&kind) => 1,
        _ => return None,
    };
    (length <= data.len()).then_some(length)
}

type Pair<'d> = (&'d [u8], &'d [u8]);

/// Names and values up to the mark of the end, and the bytes they take with it.
fn pairs(data: &[u8], depth: usize) -> Option<(Vec<Pair<'_>>, usize)> {
    let mut found = Vec::new();
    let length = read_pairs(data, depth, &mut found)?;
    Some((found, length))
}

/// `None` when they are damaged, `found` then holds those in front of that place.
fn read_pairs<'d>(data: &'d [u8], depth: usize, found: &mut Vec<Pair<'d>>) -> Option<usize> {
    if depth >= DEEPEST {
        return None;
    }
    let mut at = 0;
    loop {
        let size = usize::from(u16::from_be_bytes(*data.get(at..)?.first_chunk()?));
        at += 2;
        if size == 0 && data.get(at) == Some(&END) {
            return Some(at + 1);
        }
        let name = data.get(at..at + size)?;
        at += size;
        let length = value_length(data.get(at..)?, depth + 1)?;
        found.push((name, data.get(at..at + length)?));
        at += length;
    }
}

/// The description of the file with a new duration, without what is not true any more and what cannot be read; `None` when that is all.
fn changed_script(data: &[u8], duration: f64) -> Option<Vec<u8>> {
    let name = value_length(data, 0)?;
    let (title, rest) = data.split_at_checked(name)?;
    let list = match *rest.first()? {
        LIST => rest.get(5..)?,
        OBJECT => rest.get(1..)?,
        _ => return None,
    };
    let mut found = Vec::new();
    if read_pairs(list, 0, &mut found).is_none() && found.is_empty() {
        return None;
    }
    let kept: Vec<_> = found.iter().filter(|(name, _)| !OUTDATED.contains(name)).collect();
    let mut script = title.to_vec();
    script.push(LIST);
    script.extend((kept.len() as u32).to_be_bytes());
    for (name, value) in kept {
        script.extend((name.len() as u16).to_be_bytes());
        script.extend_from_slice(name);
        if *name == DURATION_NAME.as_bytes() {
            script.push(NUMBER);
            script.extend(duration.to_be_bytes());
        } else {
            script.extend_from_slice(value);
        }
    }
    script.extend([0, 0, END]);
    Some(script)
}

const ENHANCED_VIDEO: u8 = 0x80;

/// Whether the header of a tag ends with the distance between decoding and display.
fn has_composition(kind: u8, header: &[u8]) -> bool {
    let is_enhanced = header.first().is_some_and(|first| first & ENHANCED_VIDEO != 0);
    let named = if is_enhanced { [FOURCC_END, TRACK_END] } else { [2; 2] };
    kind == VIDEO && named.iter().any(|end| header.len() == end + 3)
}

/// Header of the tag for settings, made from that of a tag with a frame.
fn config_header(frame: &[u8], kind: u8) -> Vec<u8> {
    const ENHANCED_AUDIO: u8 = 9;
    const KEY: u8 = 1 << 4;
    const PACKET_KIND: u8 = 0xF;
    let Some(&first) = frame.first() else { return Vec::new() };
    let is_video = kind == VIDEO;
    let is_enhanced = if is_video {
        first & ENHANCED_VIDEO != 0
    } else {
        first >> 4 == ENHANCED_AUDIO
    };
    if !is_enhanced {
        return if is_video {
            vec![KEY | first & PACKET_KIND, 0, 0, 0, 0]
        } else {
            vec![first, 0]
        };
    }
    let mut header = frame.to_vec();
    let start = if is_video {
        ENHANCED_VIDEO | KEY
    } else {
        first & !PACKET_KIND
    };
    let has_tracks = first & PACKET_KIND == if is_video { VIDEO_TRACKS } else { AUDIO_TRACKS };
    header.truncate(if has_tracks { TRACK_END } else { FOURCC_END });
    let mut bytes = header.iter_mut();
    if let (Some(first), Some(second)) = (bytes.next(), bytes.next()) {
        *first = start | if has_tracks { *first & PACKET_KIND } else { 0 };
        if has_tracks {
            *second &= !PACKET_KIND;
        }
    }
    header
}

/// When the packets of the new file begin, in milliseconds.
#[derive(Default)]
struct Ends {
    first: Option<i64>,
    /// End of the last packet, which lasts as long as the one before it.
    last: i64,
    begins: BTreeMap<u32, i64>,
    /// When the last picture is shown, which is later than it is decoded.
    last_shown: i64,
}

impl Ends {
    fn add(&mut self, track: u32, time: i64, shown: i64) {
        self.last_shown = self.last_shown.max(shown);
        let before = self.begins.insert(track, time);
        self.first = Some(self.first.map_or(time, |first| first.min(time)));
        self.last = self
            .last
            .max(time + before.map_or(0, |before| (time - before).clamp(0, LONGEST_STEP)));
    }

    /// The length that the old file tells, unless its program only expected it.
    fn length(&self, stated: Option<f64>) -> f64 {
        let seconds = |time: i64| time as f64 / MILLISECONDS;
        let length = seconds(self.last.max(self.last_shown) - self.first.unwrap_or(0));
        let last_begin = self
            .begins
            .values()
            .copied()
            .max()
            .unwrap_or(self.last)
            .max(self.last_shown);
        let latest = seconds(self.last).max(seconds(last_begin) + LONGEST_LAST_FRAME);
        let is_right = |stated: &f64| (length..latest).contains(stated);
        stated.filter(is_right).unwrap_or(length)
    }
}

struct FlvWriter<'a> {
    /// Up to the description of the file.
    head: Output<'a>,
    script: &'a [u8],
    /// Of the parts that are kept, when not all is.
    duration: Option<f64>,
    ends: Ends,
    output: Output<'a>,
    /// Settings that a track starts with.
    configs: BTreeMap<u32, Vec<u8>>,
    times: RisingTimes,
}

impl<'a> FlvWriter<'a> {
    fn add_tag(&mut self, kind: u8, time: i64, header: &[u8], data: Cow<'a, [u8]>) {
        write_tag(&mut self.output, (kind, time), header, data);
    }
}

fn write_tag<'a>(output: &mut Output<'a>, (kind, time): (u8, i64), header: &[u8], data: Cow<'a, [u8]>) {
    let size = header.len() + data.len();
    let [_, s2, s1, s0] = (size as u32).to_be_bytes();
    let [t3, t2, t1, t0] = i32::try_from(time).unwrap_or(i32::MAX).to_be_bytes();
    output.push(&[kind, s2, s1, s0, t2, t1, t0, t3, 0, 0, 0]);
    output.push(header);
    output.add(data);
    output.push(&((TAG_HEADER + size) as u32).to_be_bytes());
}

impl<'a> Writer<'a> for FlvWriter<'a> {
    fn add(&mut self, mut packet: NewPacket<'a>) -> Result<()> {
        self.times.correct(&mut packet);
        const LARGEST: usize = 0xFF_FFFF;
        let kind = packet.track as u8;
        let pts = packet.pts.unwrap_or(0);
        let time = packet.dts.unwrap_or(pts).max(0);
        let mut header = packet.details.extras;
        if header.len() + packet.data.len() > LARGEST {
            return Err(Error::LimitExceeded {
                what: "size of an FLV tag in bytes",
                limit: LARGEST as u64,
            });
        }
        if let Some(config) = packet.config.or_else(|| self.configs.remove(&packet.track)) {
            self.configs.remove(&packet.track);
            self.add_tag(kind, time, &config_header(&header, kind), config.into());
        }
        if has_composition(kind, &header) {
            let [_, bytes @ ..] = ((pts - time) as i32).to_be_bytes();
            if let Some(field) = header.last_chunk_mut::<3>() {
                *field = bytes;
            }
        }
        self.ends.add(packet.track, time, pts);
        self.add_tag(kind, time, &header, packet.data);
        Ok(())
    }

    fn finish(self: Box<Self>) -> Result<Output<'a>> {
        let stated = metadata(self.script, DURATION_NAME);
        let duration = self.duration.unwrap_or_else(|| self.ends.length(stated));
        let mut output = self.head;
        match changed_script(self.script, duration) {
            Some(script) => write_tag(&mut output, (SCRIPT, 0), &[], script.into()),
            None if self.duration.is_none() && stated.is_none() && !self.script.is_empty() => {
                write_tag(&mut output, (SCRIPT, 0), &[], self.script.into());
            }
            None => {}
        }
        output.append(self.output);
        Ok(output)
    }
}

impl<'a> Rewrite<'a> for FlvDemuxer<'a> {
    fn writer(&self, changes: &Changes) -> Result<BoxedWriter<'a>> {
        let tracks = self.info.tracks.iter().filter(|track| changes.keeps(track.id));
        let script = Tag::parse(self.data, self.first_tag).filter(|tag| tag.kind == SCRIPT && !tag.is_encrypted);
        let mut writer = FlvWriter {
            head: Output::new(self.data),
            script: script
                .and_then(|tag| self.data.get(tag.body()..tag.end()))
                .unwrap_or_default(),
            duration: changes.duration(),
            ends: Ends::default(),
            output: Output::new(self.data),
            configs: tracks
                .clone()
                .filter(|track| !track.codec_config.is_empty())
                .map(|track| (track.id, track.codec_config.clone()))
                .collect(),
            times: RisingTimes::default(),
        };
        const SOUND: u8 = 4;
        const PICTURES: u8 = 1;
        let has = |is_video: bool| tracks.clone().any(|track| track.video().is_some() == is_video);
        let flags = if has(false) { SOUND } else { 0 } | if has(true) { PICTURES } else { 0 };
        let mut header = SIGNATURE.to_vec();
        header.push(flags);
        header.extend((FILE_HEADER as u32).to_be_bytes());
        header.extend([0; TAIL]);
        writer.head.push(&header);
        Ok(Box::new(writer))
    }

    #[cfg(feature = "convert")]
    fn sound_settings(&self, track: u32) -> Option<crate::containers::convert::SoundSettings> {
        let known = self.info.tracks.iter().find(|known| known.id == track)?;
        settings_of_mark(*self.sound_marks.get(&track)?, known)
    }

    /// The header in front of the data of the packet.
    fn last_details(&self) -> Details {
        Details {
            end: None,
            extras: self.last_header.to_vec(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_keeps_what_is_still_true() {
        let mut script = vec![STRING, 0, 2, b'o', b'n', LIST, 0, 0, 0, 4];
        let values = [
            ("duration", 9.0_f64),
            ("filesize", 100.0),
            ("gstfiller", 1.0),
            ("width", 64.0),
        ];
        for (name, value) in values {
            script.extend((name.len() as u16).to_be_bytes());
            script.extend(name.as_bytes());
            script.push(NUMBER);
            script.extend(value.to_be_bytes());
        }
        script.extend([0, 0, END]);
        let changed = changed_script(&script, 2.5).unwrap();
        assert_eq!(super::super::tracks::metadata(&changed, "duration"), Some(2.5));
        assert_eq!(super::super::tracks::metadata(&changed, "filesize"), None);
        assert_eq!(super::super::tracks::metadata(&changed, "gstfiller"), None);
        assert_eq!(super::super::tracks::metadata(&changed, "width"), Some(64.0));
        assert_eq!(value_length(&changed[5..], 0), Some(changed.len() - 5));
        let of_damaged = changed_script(&script[..60], 2.5).unwrap();
        assert_eq!(super::super::tracks::metadata(&of_damaged, "duration"), Some(2.5));
        assert_eq!(super::super::tracks::metadata(&of_damaged, "width"), None);
        assert_eq!(changed_script(&script[..20], 2.5), None);
    }

    #[test]
    fn a_picture_shown_long_after_its_decoding_counts_for_the_length() {
        let mut ends = Ends::default();
        for (time, shown) in [(0, 0), (1, 2000), (2, 6000)] {
            ends.add(u32::from(VIDEO), time, shown);
        }
        assert_eq!(ends.length(None), 6.0);
        assert_eq!(ends.length(Some(6.5)), 6.5);
        assert_eq!(ends.length(Some(9.0)), 6.0);
    }

    #[test]
    fn headers_for_settings() {
        const AUDIO: u8 = super::super::tag::AUDIO;
        assert_eq!(config_header(&[0x27, 1, 0, 0, 80], VIDEO), [0x17, 0, 0, 0, 0]);
        assert_eq!(config_header(&[0xAF, 1], AUDIO), [0xAF, 0]);
        let enhanced = [&[0xA1][..], b"hvc1", &[0, 0, 0]].concat();
        assert_eq!(config_header(&enhanced, VIDEO), [&[0x90][..], b"hvc1"].concat());
        assert!(has_composition(VIDEO, &enhanced) && !has_composition(VIDEO, &enhanced[..5]));
        assert_eq!(config_header(b"\x95\x01mp4a\x02", AUDIO), b"\x95\x00mp4a\x02");
    }
}
