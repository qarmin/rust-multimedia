//! Reading everything in front of the first cluster and counting what is wrong there.

use super::{
    super::{
        CRC_BYTES,
        checksum::Correction,
        element::{Element, id},
        tracks::{TYPE_AUDIO, TYPE_VIDEO},
    },
    grammar::{
        CODECS, Count, DOC_READ_VERSION, DOC_TYPE, DOC_VERSION, MAX_ID_LENGTH, MAX_SIZE_LENGTH, READ_VERSION, children,
    },
};
use crate::{containers::avc_record, search::only_difference};

const DOC_TYPES: [&[u8]; 2] = [b"matroska", b"webm"];
const TYPE_SUBTITLE: u8 = 0x11;
/// Nanoseconds in a tick, as nearly every program has it.
const USUAL_SCALE: u32 = 1_000_000;
/// Longer descriptions are not compared with their checksum here.
const LONGEST_CHECKED: usize = 1 << 20;

/// One byte that would be right in place of another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Patch {
    pub(super) offset: usize,
    pub(super) value: u8,
}

/// A place where an element begins, or should.
#[derive(Debug, Clone, Copy)]
pub(super) struct Place {
    pub(super) offset: usize,
    pub(super) parent: Option<u32>,
    pub(super) parent_end: usize,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct TrackNumber {
    pub(super) value: u64,
    /// Of its only byte.
    pub(super) offset: Option<usize>,
}

#[derive(Debug, Default)]
pub(super) struct Walk {
    pub(super) problems: usize,
    /// Elements that fit their checksum.
    pub(super) verified: usize,
    /// Elements without content or with a size that is longer than it has to be, which are legal but rare.
    pub(super) odd: usize,
    /// What is wrong first, and how many places had been seen then.
    pub(super) first: Option<(&'static str, usize)>,
    pub(super) places: Vec<Place>,
    /// Values that something else in the file tells to be wrong.
    pub(super) patches: Vec<Patch>,
    pub(super) tracks: Vec<TrackNumber>,
    /// Tracks of VP8 and VP9, whose names differ in the last byte only, and where that is.
    pub(super) vpx: Vec<(u64, Patch)>,
    pub(super) segment: Option<Element>,
    /// Where the first cluster begins.
    pub(super) cluster: Option<usize>,
}

/// The wrong byte in `avcC` or `hvcC`. Early files with HEVC have a zero for a version.
fn wrong_byte_of_settings(codec: &[u8], settings: &[u8]) -> Option<(usize, u8)> {
    const VERSION: u8 = 1;
    match codec {
        b"V_MPEG4/ISO/AVC" => avc_record::wrong_byte(settings),
        b"V_MPEGH/ISO/HEVC" => settings
            .first()
            .filter(|&&version| version > VERSION)
            .map(|_| (0, VERSION)),
        _ => None,
    }
}

fn is_odd(element: &Element, end: usize) -> bool {
    let id_length = size_of::<u32>() - element.id.leading_zeros() as usize / 8;
    let width = element.start - element.offset - id_length;
    let size = end - element.start;
    // programs that write the size later leave room for a large one
    let is_leaf = children(Some(element.id)).is_none() && !matches!(element.id, id::VOID | id::COLOUR | id::PROJECTION);
    let is_too_wide = width > 1 && size < (1 << (7 * (width - 1))) - 1;
    is_leaf && (size == 0 || is_too_wide)
}

impl Walk {
    /// Up to the first cluster, which begins at `end` unless one is met before that.
    pub(super) fn new(data: &[u8], end: usize) -> Self {
        let mut walk = Self::default();
        walk.level(data, None, 0, end);
        walk
    }

    fn problem(&mut self, what: &'static str) {
        self.problems += 1;
        self.first.get_or_insert((what, self.places.len()));
    }

    fn suggest(&mut self, right: &[u8], found: &[u8], start: usize) {
        if let Some((at, value)) = only_difference(right, found) {
            self.patches.push(Patch {
                offset: start + at,
                value,
            });
        }
    }

    fn level(&mut self, data: &[u8], parent: Option<u32>, start: usize, end: usize) {
        let Some(legal) = children(parent) else { return };
        let mut seen: Vec<u32> = Vec::new();
        let mut position = start;
        while position < end {
            self.places.push(Place {
                offset: position,
                parent,
                parent_end: end,
            });
            let Ok(element) = Element::read(data, position) else {
                self.problem("header of a Matroska element");
                return;
            };
            if parent == Some(id::SEGMENT) && element.id == id::CLUSTER {
                self.cluster = Some(position);
                break;
            }
            let count = match element.id {
                id::VOID | id::CRC32 => Some(Count::Any),
                _ => legal.iter().find(|(id, _)| *id == element.id).map(|(_, count)| *count),
            };
            match count {
                None => self.problem("Matroska element where it does not belong"),
                Some(Count::Once | Count::AtMostOnce) if seen.contains(&element.id) => {
                    self.problem("Matroska element that is there twice");
                }
                Some(_) => seen.push(element.id),
            }
            if element.id == id::SEGMENT && parent.is_none() {
                self.segment = Some(element);
                self.level(data, Some(id::SEGMENT), element.start, end);
                break;
            }
            let Some(element_end) = element.end.filter(|&element_end| element_end <= end) else {
                self.problem("size of a Matroska element");
                return;
            };
            if element.id == id::CRC32 && element_end - element.start != CRC_BYTES {
                self.problem("size of a Matroska checksum");
            }
            self.odd += usize::from(is_odd(&element, element_end));
            self.value(data, &element);
            self.level(data, Some(element.id), element.start, element_end);
            match element.id {
                id::EBML => self.versions(data, &element),
                id::TRACK_ENTRY => self.track(data, &element),
                _ => {}
            }
            // last, because the contradictions inside tell more
            self.checksum(data, &element, element_end);
            position = element_end;
        }
        let missing = |(wanted, count): &(u32, Count)| *count == Count::Once && !seen.contains(wanted);
        for _ in legal.iter().filter(|entry| missing(entry)) {
            self.problem("Matroska element that is missing");
        }
        if parent == Some(id::SEGMENT) && !seen.contains(&id::TRACKS) {
            self.problem("Matroska file: no tracks");
        }
    }

    fn checksum(&mut self, data: &[u8], element: &Element, end: usize) {
        if children(Some(element.id)).is_none() || end - element.start > LONGEST_CHECKED {
            return;
        }
        let Some(crc) = Element::read(data, element.start)
            .ok()
            .filter(|crc| crc.id == id::CRC32)
        else {
            return;
        };
        let (Some(stored), Some(start)) = (crc.payload(data).first_chunk(), crc.end) else {
            return;
        };
        let covered = data.get(start..end).unwrap_or_default();
        let stored = u32::from_le_bytes(*stored);
        if crc32fast::hash(covered) == stored {
            self.verified += 1;
        } else {
            self.problem("Matroska element: its checksum does not match");
            let found = Correction::find(covered, start, stored);
            let patch = found.and_then(|found| found.right_byte(data));
            self.patches
                .extend(patch.map(|(offset, value)| Patch { offset, value }));
        }
    }

    fn value(&mut self, data: &[u8], element: &Element) {
        let payload = element.payload(data);
        let right: &[u8] = match element.id {
            READ_VERSION => &[1],
            MAX_ID_LENGTH => &[4],
            MAX_SIZE_LENGTH => &[8],
            DOC_TYPE if !DOC_TYPES.contains(&element.string(data)) => {
                self.problem("type of an EBML file");
                for name in DOC_TYPES {
                    self.suggest(name, payload, element.start);
                }
                return;
            }
            id::TIMESTAMP_SCALE => {
                let usual = USUAL_SCALE.to_be_bytes();
                let usual = usual
                    .get(usual.len().saturating_sub(payload.len())..)
                    .unwrap_or_default();
                if payload.len() == 3 && only_difference(usual, payload).is_some() {
                    self.problem("time scale of a Matroska file");
                    self.suggest(usual, payload, element.start);
                }
                return;
            }
            _ => return,
        };
        // the header of EBML has no other values yet
        if payload.len() == right.len() && payload != right {
            self.problem("header of an EBML file");
            self.suggest(right, payload, element.start);
        }
    }

    /// Nothing can need a newer program than the version it was written by.
    fn versions(&mut self, data: &[u8], header: &Element) {
        /// The version that nearly all files need, because of this kind of block.
        const SIMPLE_BLOCKS: u8 = 2;
        let byte = |id| {
            let element = header.child(data, id)?;
            match element.payload(data) {
                &[value] => Some((element.start, value)),
                _ => None,
            }
        };
        if let (Some((_, written)), Some((offset, needed))) = (byte(DOC_VERSION), byte(DOC_READ_VERSION))
            && needed > written
        {
            self.problem("version of a Matroska file");
            let value = written.min(SIMPLE_BLOCKS);
            self.patches.push(Patch { offset, value });
        }
    }

    /// Type and codec of a track, which tell each other.
    fn track(&mut self, data: &[u8], entry: &Element) {
        let child = |id| entry.child(data, id);
        if let Some(number) = child(id::TRACK_NUMBER) {
            self.tracks.push(TrackNumber {
                value: number.unsigned(data).unwrap_or(0),
                offset: (number.payload(data).len() == 1).then_some(number.start),
            });
        }
        let (Some(codec), Some(kind)) = (child(id::CODEC_ID), child(id::TRACK_TYPE)) else {
            return;
        };
        let name = codec.string(data);
        if !CODECS.contains(&name) {
            const VP8: &[u8] = b"V_VP8";
            let is_near = |known: &&[u8]| only_difference(known, name).is_some();
            let known: Vec<&[u8]> = CODECS.into_iter().filter(is_near).collect();
            if !known.is_empty() {
                self.problem("codec of a Matroska track");
            }
            // the first pictures tell VP8 and VP9 apart
            let is_last_letter = known.contains(&VP8) && known.len() > 1;
            for known in known.into_iter().filter(|known| !is_last_letter || *known == VP8) {
                self.suggest(known, name, codec.start);
            }
        }
        if let (b"V_VP8" | b"V_VP9", Some(number), Some(&value)) = (name, self.tracks.last(), name.last()) {
            let offset = codec.start + name.len() - 1;
            self.vpx.push((number.value, Patch { offset, value }));
        }
        if let Some(settings) = child(id::CODEC_PRIVATE)
            && let Some((at, value)) = wrong_byte_of_settings(name, settings.payload(data))
        {
            self.problem("settings of a Matroska track");
            self.patches.push(Patch {
                offset: settings.start + at,
                value,
            });
        }
        let by_name = match name.first_chunk() {
            Some(b"V_") => TYPE_VIDEO as u8,
            Some(b"A_") => TYPE_AUDIO as u8,
            Some(b"S_") => TYPE_SUBTITLE,
            _ => return,
        };
        if let &[found] = kind.payload(data)
            && found != by_name
        {
            self.problem("type of a Matroska track");
            self.suggest(&[by_name], &[found], kind.start);
        }
    }
}
