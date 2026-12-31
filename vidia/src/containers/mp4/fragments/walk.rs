//! What contradicts itself in a movie fragment.

use std::{collections::BTreeMap, ops::Range};

use super::{
    super::boxes::{Boxes, FourCc, HEADER, be32, kind},
    entry_size, run_flag, track_flag,
};
use crate::{
    containers::{mp4::movie::FragmentDefaults, patch::Patch},
    search::only_difference,
};

const FREE: FourCc = *b"free";
const SKIP: FourCc = *b"skip";
const UUID: FourCc = *b"uuid";
const STYP: FourCc = *b"styp";
const SIDX: FourCc = *b"sidx";
const SSIX: FourCc = *b"ssix";
const EMSG: FourCc = *b"emsg";
const PRFT: FourCc = *b"prft";
const MFRA: FourCc = *b"mfra";
const WIDE: FourCc = *b"wide";
const PSSH: FourCc = *b"pssh";
const META: FourCc = *b"meta";
const UDTA: FourCc = *b"udta";
const SDTP: FourCc = *b"sdtp";
const SBGP: FourCc = *b"sbgp";
const SGPD: FourCc = *b"sgpd";
const SUBS: FourCc = *b"subs";
const SAIZ: FourCc = *b"saiz";
const SAIO: FourCc = *b"saio";
const SENC: FourCc = *b"senc";
const KNOWN_HEAD: u32 = 0x3_003B;
const KNOWN_RUN: u32 = 0xF05;
const RUN_FIELDS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Level {
    File,
    Fragment,
    Track,
}

impl Level {
    pub(super) const fn boxes(self) -> &'static [FourCc] {
        match self {
            Self::File => &[
                kind::MOOF,
                kind::MDAT,
                FREE,
                SKIP,
                UUID,
                STYP,
                SIDX,
                SSIX,
                EMSG,
                PRFT,
                MFRA,
                WIDE,
            ],
            Self::Fragment => &[kind::MFHD, kind::TRAF, PSSH, META, UDTA, FREE, SKIP, UUID],
            Self::Track => &[
                kind::TFHD,
                kind::TFDT,
                kind::TRUN,
                SDTP,
                SBGP,
                SGPD,
                SUBS,
                SAIZ,
                SAIO,
                SENC,
                META,
                FREE,
                SKIP,
                UUID,
            ],
        }
    }
}

/// A place where a box begins, or should.
#[derive(Debug, Clone, Copy)]
pub(super) struct Place {
    pub(super) offset: usize,
    pub(super) level: Level,
    pub(super) end: usize,
}

/// How the fragments of a track usually are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Usual {
    pub(super) head_flags: u32,
    pub(super) run_flags: Option<u32>,
    pub(super) duration: u32,
}

/// Times that the fragments around tell of.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Times {
    /// Where the track ends in the one before.
    pub(super) before: Option<i64>,
    /// Where it begins in the next one.
    pub(super) after: Option<i64>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct KnownTrack {
    pub(super) id: u32,
    pub(super) defaults: FragmentDefaults,
}

/// What the rest of the file tells of a fragment.
#[derive(Debug, Default)]
pub(super) struct Context<'c> {
    pub(super) tracks: &'c [KnownTrack],
    pub(super) offset: u64,
    pub(super) usual: BTreeMap<u32, Usual>,
    pub(super) times: BTreeMap<u32, Times>,
    /// The media data, if the runs fill it one after the other.
    pub(super) media: Option<Range<u64>>,
}

/// The data of a run.
#[derive(Debug, Clone)]
pub(super) struct Data {
    pub(super) track: u32,
    /// Place of the box.
    pub(super) at: usize,
    pub(super) flags: u32,
    pub(super) count: u32,
    pub(super) range: Range<u64>,
    /// What its place is told from.
    base: u64,
    /// Place of the size that all samples have in the header of the track.
    pub(super) size_at: Option<usize>,
}

impl Data {
    /// Places of the sizes of the samples.
    pub(super) fn size_places(&self) -> impl Iterator<Item = usize> {
        let front = self.flags & (run_flag::DATA_OFFSET | run_flag::FIRST_SAMPLE_FLAGS);
        let inside = self.flags & run_flag::DURATION;
        let fields = RUN_FIELDS / size_of::<u32>() + front.count_ones() as usize + inside.count_ones() as usize;
        let first = self.at + HEADER + fields * size_of::<u32>();
        (0..self.count as usize).map(move |sample| first + sample * entry_size(self.flags))
    }
}

#[derive(Debug, Clone)]
pub(super) struct Part {
    pub(super) track: u32,
    pub(super) usual: Usual,
    pub(super) start: Option<i64>,
    pub(super) ticks: u64,
}

#[derive(Debug, Default)]
pub(super) struct Walk {
    pub(super) problems: usize,
    /// What is legal but rare.
    pub(super) odd: usize,
    /// What is wrong first.
    pub(super) first: Option<&'static str>,
    pub(super) places: Vec<Place>,
    /// Values that something else in the file tells to be wrong.
    pub(super) patches: Vec<Patch>,
    pub(super) parts: Vec<Part>,
    pub(super) runs: Vec<Data>,
    /// Runs that do not end where the next one or the media data does, with the right end.
    pub(super) misfits: Vec<(Data, u64)>,
}

type Child = (FourCc, Range<usize>);

impl Walk {
    /// `bytes` begin with the fragment and end where the media data does.
    pub(super) fn new(bytes: &[u8], context: &Context<'_>) -> Self {
        let mut walk = Self::default();
        let top = walk.level(bytes, Level::File, 0..bytes.len());
        let Some((kind::MOOF, fragment)) = top.into_iter().next() else {
            walk.problem("movie fragment: a box with a damaged name");
            return walk;
        };
        let children = walk.level(bytes, Level::Fragment, fragment);
        if !children.iter().any(|(name, _)| *name == kind::MFHD) {
            walk.problem("movie fragment: a box that is missing");
        }
        let mut base = context.offset;
        for (_, track) in children.into_iter().filter(|(name, _)| *name == kind::TRAF) {
            base = walk.track(bytes, track, base, context);
        }
        if let Some(media) = &context.media {
            walk.compare_places(bytes, media);
        }
        walk
    }

    fn problem(&mut self, what: &'static str) {
        self.problems += 1;
        self.first.get_or_insert(what);
    }

    fn suggest(&mut self, bytes: &[u8], at: usize, right: &[u8]) {
        let found = bytes.get(at..at + right.len()).unwrap_or_default();
        if let Some((byte, value)) = only_difference(right, found) {
            self.patches.push(Patch {
                offset: at + byte,
                value,
            });
        }
    }

    /// The names of the boxes and what is in them, up to the first one that cannot be.
    fn level(&mut self, bytes: &[u8], level: Level, range: Range<usize>) -> Vec<Child> {
        let mut found = Vec::new();
        let mut position = range.start;
        while position < range.end {
            let rest = bytes.get(position..range.end).unwrap_or_default();
            if rest.iter().take(HEADER).all(|&byte| byte == 0) {
                break;
            }
            self.places.push(Place {
                offset: position,
                level,
                end: range.end,
            });
            let size = be32(rest, 0).unwrap_or(0);
            let next = Boxes::new(rest, position as u64).next().and_then(Result::ok);
            let Some(next) = next.filter(|next| !next.overruns && size > 0) else {
                self.problem("movie fragment: a box with a wrong size");
                break;
            };
            let legal = level.boxes();
            if !legal.contains(&next.kind) && legal.iter().any(|legal| only_difference(legal, &next.kind).is_some()) {
                self.problem("movie fragment: a box with a damaged name");
            }
            let start = next.payload_offset as usize;
            position = start + next.payload.len();
            found.push((next.kind, start..position));
        }
        found
    }

    /// Returns where the data of the track ends.
    fn track(&mut self, bytes: &[u8], range: Range<usize>, base: u64, context: &Context<'_>) -> u64 {
        let children = self.level(bytes, Level::Track, range);
        let of_kind = |name: FourCc| children.iter().filter(move |(found, _)| *found == name);
        let Some((_, head)) = of_kind(kind::TFHD).next() else {
            self.problem("movie fragment: a box that is missing");
            return base;
        };
        let start = of_kind(kind::TFDT)
            .next()
            .and_then(|(_, range)| self.start(bytes, range.clone()));
        let Some(head) = self.head(bytes, head.clone(), base, context) else {
            return base;
        };
        let mut end = head.base;
        let mut ticks = 0;
        let usual = context.usual.get(&head.id);
        let mut run_flags = None;
        for (_, range) in of_kind(kind::TRUN) {
            let flags = usual.and_then(|usual| usual.run_flags);
            let Some((data, lasts)) = self.run(bytes, range.clone(), &head, end, flags) else {
                break;
            };
            run_flags.get_or_insert(data.flags);
            end = data.range.end;
            ticks += lasts;
            if data.count > 0 {
                self.runs.push(data);
            }
        }
        let part = Part {
            track: head.id,
            usual: Usual {
                head_flags: head.flags,
                run_flags,
                duration: head.defaults.duration,
            },
            start,
            ticks,
        };
        let samples = self.runs.iter().filter(|run| run.track == head.id).map(|run| run.count);
        let samples = samples.fold(0, u32::saturating_add);
        self.compare_times(bytes, &part, &head, samples, of_kind(kind::TFDT).next(), context);
        self.parts.push(part);
        end
    }

    fn start(&mut self, bytes: &[u8], range: Range<usize>) -> Option<i64> {
        const LENGTHS: [usize; 2] = [8, 12];
        let payload = bytes.get(range.clone())?;
        let version = payload.first().map(|&version| usize::from(version))?;
        if LENGTHS.get(version) != Some(&payload.len()) {
            self.problem("movie fragment: a time of an unknown form");
            if let Some(right) = LENGTHS.iter().position(|&length| length == payload.len()) {
                self.suggest(bytes, range.start, &[right as u8]);
            }
            return None;
        }
        let words = payload.get(4..)?;
        let time = match *words {
            [a, b, c, d] => u64::from(u32::from_be_bytes([a, b, c, d])),
            _ => u64::from_be_bytes(*words.first_chunk()?),
        };
        let start = i64::try_from(time).ok();
        if start.is_none() {
            self.problem("movie fragment: a time that does not fit the others");
            self.suggest(bytes, range.start + 4, &[0]);
        }
        start
    }

    fn head(&mut self, bytes: &[u8], range: Range<usize>, base: u64, context: &Context<'_>) -> Option<Head> {
        const ID_AT: usize = 4;
        let payload = bytes.get(range.clone())?;
        let (flags, id) = (be32(payload, 0)?, be32(payload, ID_AT)?);
        let known = context.tracks.iter().find(|track| track.id == id);
        if known.is_none() {
            self.problem("movie fragment: a track that is not there");
            for track in context.tracks {
                self.suggest(bytes, range.start + ID_AT, &track.id.to_be_bytes());
            }
        }
        self.odd += usize::from(self.parts.iter().any(|part| part.track == id));
        let usual = context.usual.get(&id).map(|usual| usual.head_flags);
        self.odd += usize::from(usual.is_some_and(|usual| usual != flags));
        if let Some(flags) = usual {
            self.suggest(bytes, range.start, &flags.to_be_bytes());
        }
        let length = |flags: u32| {
            let wide = if flags & track_flag::BASE_DATA_OFFSET == 0 {
                0
            } else {
                8
            };
            let fields = flags & KNOWN_HEAD & 0x3A;
            8 + wide + fields.count_ones() as usize * size_of::<u32>()
        };
        let is_right = |flags: u32| flags & !KNOWN_HEAD == 0 && length(flags) == payload.len();
        if !is_right(flags) {
            self.problem("movie fragment: a track header of an unknown form");
            self.suggest_flags(bytes, range.start, flags, is_right);
            return None;
        }
        let mut head = Head {
            flags,
            id,
            base,
            defaults: known.map(|track| track.defaults).unwrap_or_default(),
            duration_at: None,
            size_at: None,
        };
        let mut at = 8;
        if flags & track_flag::BASE_DATA_OFFSET != 0 {
            head.base = u64::from_be_bytes(*payload.get(at..)?.first_chunk()?);
            at += 8;
        } else if flags & track_flag::BASE_IS_MOOF != 0 {
            head.base = context.offset;
        }
        for flag in [
            track_flag::DESCRIPTION_INDEX,
            track_flag::DEFAULT_DURATION,
            track_flag::DEFAULT_SIZE,
        ] {
            if flags & flag == 0 {
                continue;
            }
            let value = be32(payload, at)?;
            let place = Some(range.start + at);
            match flag {
                track_flag::DEFAULT_DURATION => (head.defaults.duration, head.duration_at) = (value, place),
                track_flag::DEFAULT_SIZE => (head.defaults.size, head.size_at) = (value, place),
                _ => {}
            }
            at += size_of::<u32>();
        }
        Some(head)
    }

    /// All values of one byte with which the flags would be right.
    fn suggest_flags(&mut self, bytes: &[u8], at: usize, flags: u32, is_right: impl Fn(u32) -> bool) {
        for (byte, shift) in (0..u32::BITS).step_by(8).rev().enumerate() {
            for value in 0..=u8::MAX {
                let new = flags & !(0xFF << shift) | u32::from(value) << shift;
                if new != flags && is_right(new) {
                    self.suggest(bytes, at + byte, &[value]);
                }
            }
        }
    }

    /// With how long its samples last.
    fn run(
        &mut self,
        bytes: &[u8],
        range: Range<usize>,
        head: &Head,
        previous_end: u64,
        usual: Option<u32>,
    ) -> Option<(Data, u64)> {
        const COUNT_AT: usize = 4;
        const VERSION: u32 = 0xFF00_0000;
        const NEWEST_VERSION: u32 = 1;
        let payload = bytes.get(range.clone())?;
        let (flags, count) = (be32(payload, 0)?, be32(payload, COUNT_AT)?);
        self.odd += usize::from(usual.is_some_and(|usual| usual != flags));
        let front = |flags: u32| {
            let fields = flags & (run_flag::DATA_OFFSET | run_flag::FIRST_SAMPLE_FLAGS);
            RUN_FIELDS + fields.count_ones() as usize * size_of::<u32>()
        };
        let is_right = |flags: u32| {
            let entries = (count as usize).saturating_mul(entry_size(flags));
            flags & !(KNOWN_RUN | VERSION) == 0
                && flags >> 24 <= NEWEST_VERSION
                && front(flags).saturating_add(entries) == payload.len()
        };
        if !is_right(flags) {
            self.problem("movie fragment: a run of an unknown form");
            if let Some(flags) = usual {
                self.suggest(bytes, range.start, &flags.to_be_bytes());
            }
            self.suggest_flags(bytes, range.start, flags, is_right);
            let entries = payload.len().saturating_sub(front(flags));
            if let Some(right) = entries.checked_div(entry_size(flags)) {
                self.suggest(bytes, range.start + COUNT_AT, &(right as u32).to_be_bytes());
            }
            return None;
        }
        let start = if flags & run_flag::DATA_OFFSET == 0 {
            previous_end
        } else {
            let distance = be32(payload, RUN_FIELDS)?.cast_signed();
            head.base.saturating_add_signed(distance.into())
        };
        let entries = payload.get(front(flags)..)?;
        let (words, _) = entries.as_chunks::<4>();
        let width = entry_size(flags) / size_of::<u32>();
        let sum = |field: usize| {
            let values = words.iter().skip(field).step_by(width.max(1));
            values.map(|&word| u64::from(u32::from_be_bytes(word))).sum::<u64>()
        };
        let has_durations = flags & run_flag::DURATION != 0;
        let ticks = if has_durations {
            sum(0)
        } else {
            u64::from(count) * u64::from(head.defaults.duration)
        };
        let size = if flags & run_flag::SIZE != 0 {
            sum(usize::from(has_durations))
        } else {
            u64::from(count) * u64::from(head.defaults.size)
        };
        let data = Data {
            track: head.id,
            at: range.start - HEADER,
            flags,
            count,
            range: start..start.saturating_add(size),
            base: head.base,
            size_at: head.size_at,
        };
        Some((data, ticks))
    }

    /// A time or duration is wrong when another value of one byte makes the fragments around join.
    fn compare_times(
        &mut self,
        bytes: &[u8],
        part: &Part,
        head: &Head,
        samples: u32,
        time: Option<&Child>,
        context: &Context<'_>,
    ) {
        const WHAT: &str = "movie fragment: a time that does not fit the others";
        let (Some(start), Some((_, place))) = (part.start, time) else {
            return;
        };
        let times = context.times.get(&part.track).copied().unwrap_or_default();
        let ends = |start: i64, ticks: u64| start.saturating_add_unsigned(ticks);
        // times that were rounded differ by less
        let tolerance = part.ticks / u64::from(samples.max(1));
        let differs = |a: i64, b: i64| a.abs_diff(b) > tolerance;
        let mut try_start = |right: i64| {
            let words = right.to_be_bytes();
            let length = (place.len() - 4).min(words.len());
            self.suggest(
                bytes,
                place.start + 4,
                words.get(words.len() - length..).unwrap_or_default(),
            );
        };
        let starts_wrong = match (times.before, times.after) {
            (Some(before), Some(after)) => {
                try_start(before);
                differs(before, start)
                    && differs(ends(start, part.ticks), after)
                    && !differs(ends(before, part.ticks), after)
            }
            // nothing goes back in a whole file
            (Some(before), None) => {
                try_start(before);
                before > start && differs(before, start)
            }
            (None, Some(after)) => {
                try_start(after.saturating_sub_unsigned(part.ticks));
                ends(start, part.ticks) > after && differs(ends(start, part.ticks), after)
            }
            (None, None) => false,
        };
        if starts_wrong {
            self.problem(WHAT);
        }
        let usual = context.usual.get(&part.track).map(|usual| usual.duration);
        let (Some(after), Some(usual), Some(place)) = (times.after, usual, head.duration_at) else {
            return;
        };
        let right = u64::from(samples) * u64::from(usual);
        if usual != head.defaults.duration && ends(start, part.ticks) != after && ends(start, right) == after {
            self.problem(WHAT);
            self.suggest(bytes, place, &usual.to_be_bytes());
        }
    }

    /// Whether the runs follow each other and fill the media data. Several of one track may lie between those of another.
    fn compare_places(&mut self, bytes: &[u8], media: &Range<u64>) {
        const WHAT: &str = "movie fragment: runs that do not fill the media data";
        let mut runs = self.runs.clone();
        runs.sort_by_key(|run| run.range.start);
        let mut expected = media.start;
        for (index, run) in runs.iter().enumerate() {
            if run.range.start != expected {
                self.problem(WHAT);
                self.suggest_place(bytes, &runs, expected);
            }
            let end = runs.get(index + 1).map_or(media.end, |next| next.range.start);
            if run.range.end != end && end > run.range.start {
                self.misfits.push((run.clone(), end));
            }
            expected = run.range.end;
        }
        if expected != media.end {
            self.problem(WHAT);
            self.suggest_place(bytes, &runs, expected);
        }
    }

    /// Any of the runs may belong where there is none.
    fn suggest_place(&mut self, bytes: &[u8], runs: &[Data], place: u64) {
        for run in runs.iter().filter(|run| run.flags & run_flag::DATA_OFFSET != 0) {
            let right = place.wrapping_sub(run.base).cast_signed();
            if let Ok(right) = i32::try_from(right) {
                self.suggest(bytes, run.at + HEADER + RUN_FIELDS, &right.to_be_bytes());
            }
        }
    }
}

struct Head {
    flags: u32,
    id: u32,
    base: u64,
    defaults: FragmentDefaults,
    duration_at: Option<usize>,
    size_at: Option<usize>,
}
