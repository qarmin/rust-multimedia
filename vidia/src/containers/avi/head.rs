//! Correcting damaged fields in front of the pictures, by what the rest of them tells.
//!
//! A byte is changed only when that leaves fewer contradictions than before and no other byte does it as well.

use std::{cmp::Reverse, mem};

use super::{
    AVIH, HDRL, INDX, MOVI, STRF, STRH, STRL,
    chunk::{Chunk, FourCc, JUNK, LIST, RIFF},
    stream::{BLOCK_AT, FORMAT_MP3, FORMAT_PCM, TYPE_AUDIO, TYPE_INTERLEAVED, TYPE_VIDEO, VPRP},
};
use crate::{containers::fourcc::codec_of, media::VideoCodec, search::only_difference};

/// Damaged bytes looked for in one file.
const MOST_PATCHES: usize = 16;
/// Places in front of a contradiction where its reason is looked for, besides the lists around it.
const REACH: usize = 32;
/// With more bytes in front of the pictures, a file has no description that could be corrected here.
const LONGEST: usize = 1 << 20;
const CHUNK_HEADER: usize = 8;
const MAIN_HEADER: [u8; 4] = 56_u32.to_le_bytes();
const INFO: FourCc = *b"INFO";
const ODML: FourCc = *b"odml";
const STRD: FourCc = *b"strd";
const STRN: FourCc = *b"strn";
const TYPES: [FourCc; 3] = [TYPE_VIDEO, TYPE_AUDIO, TYPE_INTERLEAVED];
const RARE_TYPES: [FourCc; 2] = [*b"txts", *b"mids"];

/// All bytes up to the pictures, corrected.
pub(super) struct MendedHead {
    pub(super) bytes: Vec<u8>,
    /// What was wrong, and where.
    pub(super) damage: Vec<(&'static str, usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    File,
    Header,
    Stream,
}

impl Level {
    const fn chunks(self) -> &'static [FourCc] {
        match self {
            Self::File => &[LIST, JUNK],
            Self::Header => &[AVIH, LIST, JUNK],
            Self::Stream => &[STRH, STRF, STRD, STRN, INDX, VPRP, JUNK],
        }
    }

    const fn lists(self) -> &'static [FourCc] {
        match self {
            Self::File => &[HDRL, INFO, MOVI],
            Self::Header => &[STRL, ODML, INFO],
            Self::Stream => &[],
        }
    }

    const fn needed(self) -> &'static [FourCc] {
        match self {
            Self::File => &[HDRL],
            Self::Header => &[AVIH, STRL],
            Self::Stream => &[STRH, STRF],
        }
    }
}

/// How good a correction is. The least is the best.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    problems: usize,
    /// A size that swallows other chunks also hides what is wrong there.
    places: Reverse<usize>,
    odd: usize,
    changed_bits: u32,
}

/// One byte that would be right in place of another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Patch {
    offset: usize,
    value: u8,
}

/// A place where a chunk begins, or should.
#[derive(Debug, Clone, Copy)]
struct Place {
    offset: usize,
    level: Level,
    end: usize,
}

/// What reading everything up to the pictures finds.
#[derive(Debug, Default)]
struct Walk {
    problems: usize,
    /// What is legal but rare.
    odd: usize,
    /// What is wrong first, and how many places had been seen then.
    first: Option<(&'static str, usize)>,
    places: Vec<Place>,
    /// Values that something else in the file tells to be wrong.
    patches: Vec<Patch>,
}

/// `None` when nothing is wrong, or nothing that could be corrected. The list with the pictures begins at `movi`.
pub(super) fn mend(data: &[u8], movi: usize) -> Option<MendedHead> {
    let head = data.get(..movi).filter(|head| head.len() <= LONGEST)?;
    if Walk::new(head).problems == 0 {
        return None;
    }
    let mut bytes = head.to_vec();
    let mut damage = Vec::new();
    while damage.len() < MOST_PATCHES {
        let Some((what, patch)) = next_patch(&mut bytes) else {
            break;
        };
        *bytes.get_mut(patch.offset)? = patch.value;
        damage.push((what, patch.offset));
    }
    (!damage.is_empty()).then_some(MendedHead { bytes, damage })
}

/// The byte that is most likely wrong, with what it is right for.
fn next_patch(bytes: &mut [u8]) -> Option<(&'static str, Patch)> {
    let before = Walk::new(bytes);
    let (what, seen) = before.first?;
    let mut patches = before.patches;
    let reach = before.places.get(..seen).unwrap_or(&before.places);
    let skipped = reach.len().saturating_sub(REACH);
    for (index, place) in reach.iter().enumerate() {
        if index >= skipped || place.level != Level::Stream {
            names(bytes, place, &mut patches);
            sizes(bytes, place, &mut patches);
        }
    }
    let mut best: Option<(Rank, Patch)> = None;
    let mut is_only_one = true;
    for patch in patches {
        let byte = bytes.get_mut(patch.offset)?;
        let old = mem::replace(byte, patch.value);
        let walk = Walk::new(bytes);
        *bytes.get_mut(patch.offset)? = old;
        let rank = Rank {
            problems: walk.problems,
            places: Reverse(walk.places.len()),
            odd: walk.odd,
            changed_bits: (old ^ patch.value).count_ones(),
        };
        match &best {
            Some((_, known)) if *known == patch => {}
            Some((least, _)) if rank == *least => is_only_one = false,
            Some((least, _)) if rank > *least => {}
            _ => {
                best = Some((rank, patch));
                is_only_one = true;
            }
        }
    }
    let (rank, patch) = best?;
    (is_only_one && rank.problems < before.problems).then_some((what, patch))
}

fn field(data: &[u8], at: usize) -> Option<FourCc> {
    data.get(at..)?.first_chunk().copied()
}

fn number(data: &[u8], at: usize) -> Option<u32> {
    field(data, at).map(u32::from_le_bytes)
}

fn short(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..)?.first_chunk()?;
    Some(u16::from_le_bytes(*bytes).into())
}

/// Names of chunks and lists that differ in a byte from the one at this place.
fn names(bytes: &[u8], place: &Place, patches: &mut Vec<Patch>) {
    let mut near = |at: usize, legal: &[FourCc]| {
        let Some(found) = field(bytes, at) else { return };
        let right = legal.iter().filter_map(|name| only_difference(name, &found));
        patches.extend(right.map(|(byte, value)| Patch {
            offset: at + byte,
            value,
        }));
    };
    near(place.offset, place.level.chunks());
    near(place.offset + CHUNK_HEADER, place.level.lists());
}

/// Sizes that differ in a byte from the one at this place and lead to something that can stand there.
fn sizes(bytes: &[u8], place: &Place, patches: &mut Vec<Patch>) {
    let start = place.offset + CHUNK_HEADER;
    let Some(found) = field(bytes, place.offset + 4) else {
        return;
    };
    let leads_on = |size: u32| {
        let end = start + size as usize;
        let is_sibling = |at: usize| {
            at == place.end
                || at < place.end && field(bytes, at).is_some_and(|name| place.level.chunks().contains(&name))
        };
        is_sibling(end) || size % 2 == 1 && is_sibling(end + 1)
    };
    for at in 0..found.len() {
        for value in 0..=u8::MAX {
            let mut size = found;
            if let Some(byte) = size.get_mut(at)
                && mem::replace(byte, value) != value
                && leads_on(u32::from_le_bytes(size))
            {
                let offset = place.offset + 4 + at;
                patches.push(Patch { offset, value });
            }
        }
    }
}

impl Walk {
    fn new(head: &[u8]) -> Self {
        /// The name of the file behind the header of the outermost list.
        const START: usize = 12;
        let mut walk = Self::default();
        walk.level(head, Level::File, START, head.len());
        walk
    }

    fn problem(&mut self, what: &'static str) {
        self.problems += 1;
        self.first.get_or_insert((what, self.places.len()));
    }

    fn suggest(&mut self, right: &[u8], found: &[u8], offset: usize) {
        if let Some((at, value)) = only_difference(right, found) {
            self.patches.push(Patch {
                offset: offset + at,
                value,
            });
        }
    }

    fn level(&mut self, data: &[u8], level: Level, start: usize, end: usize) {
        let mut seen: Vec<FourCc> = Vec::new();
        let mut position = start;
        while position < end {
            let rest = data.get(position..end).unwrap_or_default();
            if rest.iter().all(|&byte| byte == 0) {
                break;
            }
            self.places.push(Place {
                offset: position,
                level,
                end,
            });
            let Ok(chunk) = Chunk::read(data, position) else {
                self.problem("header of an AVI chunk");
                return;
            };
            if chunk.id == RIFF {
                self.problem("AVI list where it does not belong");
                return;
            }
            let (name, legal) = match chunk.list {
                Some(name) => (name, level.lists()),
                None => (chunk.id, level.chunks()),
            };
            if !legal.contains(&name) && legal.iter().any(|legal| only_difference(legal, &name).is_some()) {
                self.problem("name of an AVI chunk");
            }
            if chunk.end > end || chunk.end < chunk.start {
                self.problem("size of an AVI chunk");
                return;
            }
            if name == AVIH && only_difference(&MAIN_HEADER, &(chunk.len() as u32).to_le_bytes()).is_some() {
                self.problem("size of an AVI chunk");
            }
            self.odd += usize::from(!chunk.len().is_multiple_of(2) || level == Level::Header && name == INFO);
            seen.push(name);
            match name {
                HDRL => self.level(data, Level::Header, chunk.start, chunk.end),
                STRL => self.level(data, Level::Stream, chunk.start, chunk.end),
                _ => {}
            }
            if level == Level::Stream && name == STRF {
                self.stream(data, start, &chunk);
            }
            let is_unpadded = field(data, chunk.end).is_some_and(|name| level.chunks().contains(&name));
            position = if is_unpadded { chunk.end } else { chunk.next() };
        }
        for _ in level.needed().iter().filter(|needed| !seen.contains(needed)) {
            self.problem("AVI chunk that is missing");
        }
    }

    /// The header of a stream in front of its format, which tell each other what they are.
    fn stream(&mut self, data: &[u8], start: usize, format: &Chunk) {
        const HANDLER_AT: usize = 4;
        let Some(header) = Chunk::read(data, start).ok().filter(|chunk| chunk.id == STRH) else {
            return;
        };
        let Some(kind) = field(header.payload(data), 0) else {
            return;
        };
        let is_known = TYPES.contains(&kind) || RARE_TYPES.contains(&kind);
        if !is_known && TYPES.iter().any(|known| only_difference(known, &kind).is_some()) {
            self.problem("type of an AVI stream");
            for known in TYPES {
                self.suggest(&known, &kind, header.start);
            }
        }
        match kind {
            TYPE_VIDEO => {
                let handler = field(header.payload(data), HANDLER_AT);
                self.bitmap(data, format, handler.unwrap_or_default());
            }
            TYPE_AUDIO => self.wave(data, format),
            _ => {}
        }
    }

    fn bitmap(&mut self, data: &[u8], format: &Chunk, handler: FourCc) {
        const BITMAP_HEADER: u32 = 40;
        const COMPRESSION_AT: usize = 16;
        let payload = format.payload(data);
        let whole = payload.len() as u32;
        if let Some(size) = field(payload, 0)
            && !(BITMAP_HEADER..=whole).contains(&u32::from_le_bytes(size))
        {
            let right = [BITMAP_HEADER, whole].map(u32::to_le_bytes);
            if right.iter().any(|right| only_difference(right, &size).is_some()) {
                self.problem("size of an AVI format");
                for right in right {
                    self.suggest(&right, &size, format.start);
                }
            }
        }
        let is_known = |name| !matches!(codec_of(name), VideoCodec::Other(_));
        if let Some(name) = field(payload, COMPRESSION_AT)
            && !is_known(name)
            && is_known(handler)
        {
            let (mut large, mut small) = (handler, handler);
            large.make_ascii_uppercase();
            small.make_ascii_lowercase();
            let right = [handler, large, small];
            let mut near = right.iter().filter(|right| only_difference(*right, &name).is_some());
            if let Some(right) = near.next() {
                self.problem("codec of an AVI stream");
                self.suggest(right, &name, format.start + COMPRESSION_AT);
            }
        }
    }

    fn wave(&mut self, data: &[u8], format: &Chunk) {
        const CHANNELS_AT: usize = 2;
        const RATE_AT: usize = 4;
        const BYTES_PER_SECOND_AT: usize = 8;
        const BITS_AT: usize = 14;
        const EXTRA_AT: usize = 16;
        /// What the format of MP3 has behind the others.
        const EXTRA_OF_MP3: u32 = 12;
        let payload = format.payload(data);
        let Some(tag) = payload.first_chunk::<2>() else { return };
        const WAVE_FORMAT: u32 = 18;
        let extra = short(payload, EXTRA_AT);
        let length = payload.len() as u32;
        let differs = |told: u32| only_difference(&told.to_le_bytes(), &length.to_le_bytes()).is_some();
        // ffmpeg counts the byte that pads the chunk as part of it, others write the size of the whole format
        let is_usual = |extra: u32| (extra + WAVE_FORMAT).next_multiple_of(2) == length || extra == length;
        let is_cut = length == WAVE_FORMAT - 1;
        if is_cut || extra.is_some_and(|extra| differs(extra + WAVE_FORMAT) && !is_usual(extra)) {
            self.problem("size of an AVI chunk");
        }
        let near_mp3 = only_difference(&FORMAT_MP3, tag);
        if near_mp3.is_some() && extra == Some(EXTRA_OF_MP3) {
            self.problem("format of the sound of an AVI file");
            self.suggest(&FORMAT_MP3, tag, format.start);
        }
        let numbers = (
            short(payload, CHANNELS_AT),
            number(payload, RATE_AT),
            number(payload, BYTES_PER_SECOND_AT),
            short(payload, BLOCK_AT),
            short(payload, BITS_AT),
        );
        let (Some(channels), Some(rate), Some(speed), Some(block), Some(bits)) = numbers else {
            return;
        };
        if *tag != FORMAT_PCM || channels == 0 || bits == 0 || block == 0 {
            return;
        }
        let mut compare = |right: Option<u32>, found: u32, at: usize, length: usize| {
            let bytes = right.unwrap_or(0).to_le_bytes();
            let bytes = bytes.get(..length).unwrap_or_default();
            let found = found.to_le_bytes();
            self.suggest(bytes, found.get(..length).unwrap_or_default(), format.start + at);
        };
        let frame = channels.saturating_mul(bits.div_ceil(8));
        let is_right_block = frame == block;
        let is_right_speed = rate.checked_mul(block) == Some(speed);
        if !is_right_block {
            compare(Some(frame), block, BLOCK_AT, 2);
            compare(block.checked_mul(8).map(|bits| bits / channels), bits, BITS_AT, 2);
            compare(Some(block / bits.div_ceil(8)), channels, CHANNELS_AT, 2);
        }
        if !is_right_speed {
            compare(rate.checked_mul(block), speed, BYTES_PER_SECOND_AT, 4);
            compare(Some(speed / block), rate, RATE_AT, 4);
        }
        for is_right in [is_right_block, is_right_speed] {
            if !is_right {
                self.problem("format of the sound of an AVI file");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_byte_of_the_structure_is_found() {
        let data = include_bytes!("../../../tests/corpus/avi/audio_mp3.avi");
        let place = |name: &[u8]| data.windows(name.len()).position(|found| found == name).unwrap();
        let movi = place(b"movi") - CHUNK_HEADER;
        assert!(mend(data, movi).is_none());
        let head = &data[..movi];
        let mut lost = Vec::new();
        let places = Walk::new(head).places;
        // what is left of the room for an index of indexes looks like two chunks with another size
        let room = head.windows(4).rposition(|name| name == ODML).unwrap() - CHUNK_HEADER;
        let places = places
            .iter()
            .filter(|place| place.offset != room && place.level != Level::File);
        for place in places.flat_map(|place| place.offset..place.offset + CHUNK_HEADER) {
            for mask in [0x01, 0x80, 0xFF] {
                let mut damaged = head.to_vec();
                damaged[place] ^= mask;
                if mend(&damaged, movi).is_none_or(|mended| mended.bytes != head) {
                    lost.push((place, mask));
                }
            }
        }
        assert_eq!(lost, []);
    }

    #[test]
    fn unusual_sizes_of_other_programs_are_right() {
        let data = include_bytes!("../../../tests/corpus/avi/audio_mp3.avi");
        let movi = data.windows(4).position(|found| found == b"movi").unwrap() - CHUNK_HEADER;
        let sound = data.windows(4).position(|found| found == b"auds").unwrap();
        let extra = sound + 64 + 16;
        assert_eq!(data[extra], 12);
        // the padding counted, the size of the whole format, and none at all
        for size in [11, 30, 0] {
            let mut data = data.to_vec();
            data[extra] = size;
            assert!(mend(&data, movi).is_none(), "{size}");
        }
    }
}
