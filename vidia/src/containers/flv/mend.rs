//! Tags whose header has a few wrong bytes, which the tags around them and what is in them correct.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

use super::tag::{AUDIO, SCRIPT, TAG_HEADER, TAIL, Tag, VIDEO};
use crate::{
    codecs::{aac, order::units_of_record, parameters},
    containers::avc_record,
    media::VideoCodec,
};

const ENHANCED_VIDEO: u8 = 0x80;
const ENHANCED_SOUND: u8 = 0x90;
const AAC: u8 = 10;
/// The specification allows no other.
const MARK_OF_AAC: u8 = 0xAF;
const H264: u8 = 7;
const HEVC: u8 = 12;
/// Of the header in front of H.264 and HEVC.
const VIDEO_FIELDS: usize = 5;
const SOUND_FIELDS: usize = 2;
const SETTINGS: u8 = 0;
const FRAME: u8 = 1;

/// What the tags of a kind have in common.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Neighbour {
    time: i64,
    /// First byte of the body.
    mark: u8,
}

/// What was read so far.
#[derive(Debug, Clone, Default)]
pub(super) struct Seen {
    /// The last tag of every kind, but for settings.
    last: BTreeMap<u8, Neighbour>,
    /// Kinds that had settings.
    described: BTreeSet<u8>,
}

impl Seen {
    /// For a place in the middle of a file.
    pub(super) fn behind_settings() -> Self {
        Self {
            described: BTreeSet::from([AUDIO, VIDEO]),
            ..Self::default()
        }
    }

    pub(super) fn add(&mut self, data: &[u8], tag: Tag) {
        if let Some(neighbour) = neighbour(data, tag) {
            self.last.insert(tag.kind, neighbour);
        } else if is_settings(tag.kind, &with_mark(tag, body(data, tag))) {
            self.described.insert(tag.kind);
        }
    }

    fn get(&self, kind: u8) -> Option<Neighbour> {
        self.last.get(&kind).copied()
    }
}

/// A tag as it was before the damage.
#[derive(Debug, Clone, Copy)]
pub(super) struct Mended {
    pub(super) tag: Tag,
    pub(super) what: &'static str,
}

const fn codec_of(mark: u8) -> u8 {
    mark & 0xF
}

const fn has_units(codec: u8) -> bool {
    matches!(codec, H264 | HEVC)
}

fn body(data: &[u8], tag: Tag) -> &[u8] {
    data.get(tag.body()..tag.end()).unwrap_or_default()
}

/// Settings may be told at any time.
fn is_settings(kind: u8, body: &[u8]) -> bool {
    let &[mark, packet, ..] = body else { return false };
    let has_packet = if kind == VIDEO {
        mark & ENHANCED_VIDEO == 0 && has_units(codec_of(mark))
    } else {
        mark >> 4 == AAC
    };
    has_packet && packet == SETTINGS
}

fn neighbour(data: &[u8], tag: Tag) -> Option<Neighbour> {
    let body = body(data, tag);
    let body = &*with_mark(tag, body);
    let is_media = tag.kind != SCRIPT && !tag.is_encrypted && !is_settings(tag.kind, body);
    body.first()
        .filter(|_| is_media)
        .map(|&mark| Neighbour { time: tag.time, mark })
}

/// The next tags of a kind behind a place.
fn ahead(data: &[u8], start: usize, kind: u8) -> impl Iterator<Item = Neighbour> {
    const REACH: usize = 64;
    let next = |tag: &Tag| Tag::parse(data, tag.end() + TAIL);
    std::iter::successors(Tag::parse(data, start), next)
        .take(REACH)
        .filter(move |tag| tag.kind == kind)
        .filter_map(|tag| neighbour(data, tag))
}

/// The tag at `start`, whose own size does not lead to the next one, which is at `next`: the size behind it still tells its place.
pub(super) fn before(data: &[u8], start: usize, next: usize, seen: &Seen) -> Option<Mended> {
    const HEADER: &str = "header of an FLV tag";
    let header = data.get(start..)?.first_chunk::<TAG_HEADER>()?;
    let &[kind, s2, s1, s0, t2, t1, t0, t3, ..] = header;
    let tag_of = |size: usize| Tag {
        kind,
        is_encrypted: false,
        start,
        size,
        time: i64::from(i32::from_be_bytes([t3, t2, t1, t0])),
        marks: None,
    };
    let told = u32::from_be_bytes([0, s2, s1, s0]) as usize;
    let by_place = || next.checked_sub(TAIL + TAG_HEADER)?.checked_sub(start);
    let is_right = |tag: &Tag| tag.is_confirmed(data) && Tag::parse(data, tag.end() + TAIL).is_some();
    let sizes = [Some(told), by_place()];
    let mut tag = sizes.into_iter().flatten().map(tag_of).find(is_right)?;
    let mark = *body(data, tag).first()?;
    tag.kind = match kind {
        AUDIO | VIDEO | SCRIPT => kind,
        _ => kind_of(data, tag, mark, seen)?,
    };
    let tag = inside(data, tag, seen).map_or(tag, |mended| mended.tag);
    Some(Mended { tag, what: HEADER })
}

/// The kind whose tags begin with such a byte.
fn kind_of(data: &[u8], tag: Tag, mark: u8, seen: &Seen) -> Option<u8> {
    const TEXT: u8 = 2;
    let usual = |kind: u8| {
        let known = seen.get(kind);
        known.or_else(|| ahead(data, tag.end() + TAIL, kind).next())
    };
    if usual(AUDIO).is_some_and(|sound| sound.mark == mark) {
        return Some(AUDIO);
    }
    let is_video = |video: Neighbour| {
        mark & ENHANCED_VIDEO == video.mark & ENHANCED_VIDEO
            && codec_of(video.mark) == codec_of(mark)
            && matches!(mark >> 4 & 7, 1..=5)
    };
    if usual(VIDEO).is_some_and(is_video) {
        return Some(VIDEO);
    }
    (mark == TEXT && seen.last.is_empty()).then_some(SCRIPT)
}

/// What the fields of a tag should be, which lies in its right place. `None` when nothing speaks against them.
pub(super) fn inside(data: &[u8], tag: Tag, seen: &Seen) -> Option<Mended> {
    const TIME: &str = "time of an FLV tag";
    const MARK: &str = "header of the data in an FLV tag";
    if tag.kind == SCRIPT || tag.is_encrypted {
        return None;
    }
    let bytes = body(data, tag);
    let &mark = bytes.first()?;
    if is_enhanced(tag.kind, bytes) {
        return None;
    }
    let known = seen.get(tag.kind);
    let mut mended = tag;
    if known.is_none_or(|known| !is_alike(tag.kind, mark, known.mark)) {
        let kind = kind_of(data, tag, mark, seen).filter(|&kind| kind != SCRIPT);
        let is_strange = ahead(data, tag.end() + TAIL, tag.kind)
            .next()
            .is_some_and(|next| !is_alike(tag.kind, mark, next.mark));
        if let Some(kind) = kind.filter(|&kind| kind != tag.kind && is_strange) {
            mended.kind = kind;
        }
    }
    let marks = marks(data, mended, seen);
    if let Some(marks) = marks {
        mended.marks = Some(marks);
    }
    let time = time(data, mended, seen);
    mended.time = time.unwrap_or(tag.time);
    let what = if marks.is_some() || mended.kind != tag.kind {
        MARK
    } else {
        TIME
    };
    (what == MARK || time.is_some()).then_some(Mended { tag: mended, what })
}

/// The first two bytes of the body with their corrections.
pub(super) fn with_mark(tag: Tag, body: &[u8]) -> Cow<'_, [u8]> {
    let Some(marks) = tag.marks else {
        return Cow::Borrowed(body);
    };
    let mut body = body.to_vec();
    for (byte, mark) in body.iter_mut().zip(marks) {
        *byte = mark;
    }
    Cow::Owned(body)
}

/// Whether the codec has a name of four letters, as those of Enhanced RTMP. Tags of such a track may stand between those of an old
/// one.
fn is_enhanced(kind: u8, body: &[u8]) -> bool {
    /// In front of the name, and the same where a byte tells how many tracks follow.
    const NAME_AT: [usize; 2] = [1, 2];
    let is_marked = |&mark: &u8| match kind {
        VIDEO => mark & ENHANCED_VIDEO != 0,
        _ => mark & 0xF0 == ENHANCED_SOUND,
    };
    let is_name = |name: &[u8; 4]| {
        name.iter()
            .all(|byte| matches!(byte, b' ' | b'-' | b'.') || byte.is_ascii_alphanumeric())
    };
    let names = NAME_AT.iter().filter_map(|&at| body.get(at..)?.first_chunk());
    body.first().is_some_and(is_marked) && names.into_iter().any(is_name)
}

fn is_alike(kind: u8, mark: u8, other: u8) -> bool {
    if kind == VIDEO {
        mark & ENHANCED_VIDEO == other & ENHANCED_VIDEO
            && (mark & ENHANCED_VIDEO != 0 || codec_of(mark) == codec_of(other) && matches!(mark >> 4, 1..=5))
    } else {
        mark == other
    }
}

/// The first two bytes of the body when they are not what the tags on both sides and the data say.
fn marks(data: &[u8], tag: Tag, seen: &Seen) -> Option<[u8; 2]> {
    let bytes = body(data, tag);
    let &[mark, packet, ..] = bytes else { return None };
    let usual = usual_mark(data, tag, seen);
    let mut marks = [mark, packet];
    if let Some(usual) = usual {
        marks[0] = if tag.kind == VIDEO {
            of_picture(usual, mark, bytes)
        } else {
            usual
        };
    }
    marks[1] = packet_of(tag.kind, marks, bytes, seen);
    (marks != [mark, packet]).then_some(marks)
}

/// The mark that the tags before and behind this one share, when this one has another.
fn usual_mark(data: &[u8], tag: Tag, seen: &Seen) -> Option<u8> {
    /// Commands to the player are short.
    const LONGEST_COMMAND: usize = 16;
    const COMMAND: u8 = 5;
    let &mark = body(data, tag).first()?;
    let known = seen.get(tag.kind);
    let is_command = tag.kind == VIDEO && mark >> 4 == COMMAND && tag.size > LONGEST_COMMAND;
    if known.is_some_and(|known| is_alike(tag.kind, mark, known.mark)) && !is_command {
        return None;
    }
    let mut next = ahead(data, tag.end() + TAIL, tag.kind);
    let before = known.or_else(|| next.next())?;
    // the last tag has none behind it, but AAC has only one mark
    let behind = next
        .next()
        .or_else(|| (tag.kind == AUDIO && before.mark == MARK_OF_AAC).then_some(before))?;
    let is_plain = |mark: u8| match tag.kind {
        VIDEO => mark & ENHANCED_VIDEO == 0,
        _ => mark & 0xF0 != ENHANCED_SOUND,
    };
    let agree = is_plain(before.mark) && is_alike(tag.kind, before.mark, behind.mark);
    let is_other = !is_alike(tag.kind, mark, before.mark) || is_command;
    (agree && is_other).then_some(before.mark)
}

/// The mark of a picture of the codec that `usual` names.
fn of_picture(usual: u8, mark: u8, body: &[u8]) -> u8 {
    const KEY: u8 = 1;
    const BETWEEN: u8 = 2;
    const DISPOSABLE: u8 = 3;
    let codec = codec_of(usual);
    let told = mark >> 4;
    if matches!(told, KEY..=DISPOSABLE) {
        return told << 4 | codec;
    }
    let test = match codec {
        H264 => parameters::key_test(VideoCodec::H264),
        HEVC => parameters::key_test(VideoCodec::Hevc),
        _ => None,
    };
    let content = body.get(VIDEO_FIELDS..).unwrap_or_default();
    let is_settings = has_units(codec) && body.get(1) == Some(&SETTINGS);
    let is_key = is_settings || test.is_some_and(|test| test(content));
    (if is_key { KEY } else { BETWEEN }) << 4 | codec
}

/// Whether the body holds settings or a frame, by what it looks like.
fn packet_of(kind: u8, [mark, packet]: [u8; 2], body: &[u8], seen: &Seen) -> u8 {
    /// Settings of AAC but for those with a table of channels.
    const LONGEST_SETTINGS: usize = 7;
    /// The same with such a table.
    const LONGEST_TABLE: usize = 64;
    let is_known = seen.get(kind).is_some();
    let codec = codec_of(mark);
    if kind == VIDEO && mark & ENHANCED_VIDEO == 0 && has_units(codec) {
        let content = body.get(VIDEO_FIELDS..).unwrap_or_default();
        let codec = if codec == H264 {
            VideoCodec::H264
        } else {
            VideoCodec::Hevc
        };
        // settings in the middle of a file with a wrong version are rare, and looking for them takes time
        let may_be_record = !is_known || content.first() == Some(&1);
        return match (may_be_record && is_record(codec, content), packet) {
            _ if content.is_empty() => packet,
            (true, _) => SETTINGS,
            (false, SETTINGS) if !consists_of_units(content) => packet,
            (false, _) => FRAME,
        };
    }
    if kind == AUDIO && mark >> 4 == AAC {
        let content = body.get(SOUND_FIELDS..).unwrap_or_default();
        let is_short = content.len() <= LONGEST_SETTINGS;
        // some programs reserve room behind them
        let used = content.iter().rposition(|&byte| byte != 0).map_or(0, |last| last + 1);
        let looks_like_settings = is_short && aac::rate_and_channels(content).is_some_and(|(_, count)| count > 0);
        return match packet {
            _ if content.is_empty() => packet,
            SETTINGS if is_known && used > LONGEST_SETTINGS || used > LONGEST_TABLE => FRAME,
            FRAME if !is_known && !seen.described.contains(&kind) && looks_like_settings => SETTINGS,
            SETTINGS | FRAME => packet,
            _ if looks_like_settings => SETTINGS,
            _ => FRAME,
        };
    }
    packet
}

/// `avcC` or `hvcC`, whose first byte is a version, where units have a length.
fn is_record(codec: VideoCodec, content: &[u8]) -> bool {
    let has_shape = match codec {
        VideoCodec::H264 => {
            avc_record::wrong_byte(content).is_some() || matches!(content, [1, _, _, _, 0xFC..=0xFF, 0xE0..=0xFF, ..])
        }
        _ => content.first() == Some(&1),
    };
    let units = || units_of_record(codec, content);
    has_shape
        && units()
            .into_iter()
            .any(|unit| parameters::picture_size(codec, unit).is_some())
}

fn consists_of_units(content: &[u8]) -> bool {
    const LENGTH: usize = 4;
    let mut rest = content;
    while let Some((length, behind)) = rest.split_first_chunk::<LENGTH>() {
        let Some(behind) = behind.get(u32::from_be_bytes(*length) as usize..) else {
            return false;
        };
        rest = behind;
    }
    rest.is_empty()
}

/// The time between those of the tags of the same kind, when a single wrong byte put it somewhere else.
fn time(data: &[u8], tag: Tag, seen: &Seen) -> Option<i64> {
    /// Steps up to this are usual, and a wrong last byte makes no larger one.
    const USUAL_STEP: i64 = 200;
    let before = seen.get(tag.kind)?.time;
    let step = tag.time - before;
    if (0..USUAL_STEP).contains(&step) || is_settings(tag.kind, &with_mark(tag, body(data, tag))) {
        return None;
    }
    let behind = ahead(data, tag.end() + TAIL, tag.kind).next()?.time;
    let right = before..=behind;
    if right.contains(&tag.time) {
        return None;
    }
    let time = i32::try_from(tag.time).ok()?.to_le_bytes();
    let candidates = (1..time.len()).flat_map(|at| {
        [before, behind].into_iter().filter_map(move |near| {
            let mut candidate = time;
            *candidate.get_mut(at)? = *i32::try_from(near).ok()?.to_le_bytes().get(at)?;
            Some(i64::from(i32::from_le_bytes(candidate)))
        })
    });
    let mut candidates = candidates.filter(|time| right.contains(time));
    candidates.next()
}
