//! Correcting damaged fields of movie fragments, by what their boxes, the media data and the fragments around tell.
//!
//! A byte is changed only when that leaves fewer contradictions than before and no other byte does it as well. What only the media data or
//! the times contradict counts only in files whose other fragments agree with them.

use std::{cmp::Reverse, collections::BTreeMap, mem};

use super::{
    super::boxes::{Boxes, FourCc, HEADER, Mp4Box, be32, kind},
    Mp4Track, run_flag,
    walk::{Context, Data, KnownTrack, Place, Times, Walk},
};
use crate::{
    containers::patch::{Patch, only_best},
    limits::Cancel,
    search::only_difference,
};

/// Fragments corrected in one file.
const MOST_FRAGMENTS: usize = 64;
/// Damaged bytes looked for in one fragment.
const MOST_PATCHES: usize = 4;
/// Longer ones are not corrected, as every try reads all of it.
const LONGEST: usize = 1 << 20;
/// Files with more fragments of a strange form than usual ones, and more than this, are only unusual.
const FEW: usize = 2;

/// A fragment that takes the place of a damaged one.
#[derive(Debug)]
pub(in super::super) struct MendedFragment {
    /// With its header.
    bytes: Vec<u8>,
    offset: u64,
    pub(in super::super) damage: Vec<&'static str>,
}

impl MendedFragment {
    pub(in super::super) fn as_box(&self) -> Mp4Box<'_> {
        Mp4Box {
            kind: kind::MOOF,
            offset: self.offset,
            payload_offset: self.offset + HEADER as u64,
            payload: self.bytes.get(HEADER..).unwrap_or_default(),
            overruns: false,
        }
    }
}

/// How good a correction is. The least is the best.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    problems: usize,
    /// A size that swallows other boxes also hides what is wrong there.
    places: Reverse<usize>,
    odd: usize,
    changed_bits: u32,
}

/// A fragment as it is in the file.
struct Original<'a> {
    offset: u64,
    /// Up to the media data, as they are in the file; `walk` is that of the corrected ones.
    bytes: &'a [u8],
    media: Option<std::ops::Range<u64>>,
    walk: Walk,
}

impl<'a> Original<'a> {
    fn new(data: &'a [u8], moof: &Mp4Box<'_>, tracks: &[KnownTrack]) -> Option<Self> {
        let start = usize::try_from(moof.offset).ok()?;
        let own_end = moof.payload_offset as usize + moof.payload.len();
        let media_at = |place: usize| {
            let found = Boxes::new(data.get(place..)?, place as u64).next()?.ok()?;
            (found.kind == kind::MDAT).then_some(found)
        };
        let media = media_at(own_end).or_else(|| {
            let near = data.get(start..)?;
            let near = near.get(..LONGEST).unwrap_or(near);
            let name = memchr::memmem::find(near, &kind::MDAT)?;
            media_at((start + name).checked_sub(size_of::<FourCc>())?)
        });
        let end = media.map_or(own_end, |media| media.offset as usize);
        let bytes = data.get(start..end).filter(|bytes| bytes.len() <= LONGEST)?;
        let context = Context {
            tracks,
            offset: moof.offset,
            ..Context::default()
        };
        let walk = Walk::new(bytes, &context);
        let media = media.filter(|media| !media.overruns);
        Some(Self {
            offset: moof.offset,
            bytes,
            media: media.map(|media| media.payload_offset..media.payload_offset + media.payload.len() as u64),
            walk,
        })
    }

    const fn is_clean(&self) -> bool {
        self.walk.problems == 0
    }

    /// Whether the runs fill the media data one after the other, `None` when nobody can tell.
    fn is_packed(&self) -> Option<bool> {
        let media = self.media.as_ref().filter(|_| self.is_clean())?;
        let mut places: Vec<_> = self
            .walk
            .runs
            .iter()
            .map(|run| (run.range.start, run.range.end))
            .collect();
        places.sort_unstable();
        let starts = places.iter().map(|&(start, _)| start).chain([media.end]);
        let ends = places.iter().map(|&(_, end)| end);
        Some(starts.eq([media.start].into_iter().chain(ends)))
    }

    fn times(&self, track: u32) -> Option<(i64, i64)> {
        let part = self.walk.parts.iter().find(|part| part.track == track)?;
        let start = part.start.filter(|_| self.is_clean())?;
        Some((start, start.saturating_add_unsigned(part.ticks)))
    }
}

/// Corrected fragments by their numbers.
pub(in super::super) fn mend(
    data: &[u8],
    fragments: &[Mp4Box<'_>],
    tracks: &[Mp4Track<'_>],
    cancel: &Cancel,
) -> BTreeMap<usize, MendedFragment> {
    let known = tracks.iter().map(|track| KnownTrack {
        id: track.info.id,
        defaults: track.defaults,
    });
    let known: Vec<KnownTrack> = known.collect();
    let all = fragments.iter().take_while(|_| !cancel.is_cancelled());
    let mut all: Vec<Option<Original<'_>>> = all.map(|moof| Original::new(data, moof, &known)).collect();
    let rules = Rules::new(&all);
    let mut mended = BTreeMap::new();
    if rules.is_unusual {
        return mended;
    }
    // those at the ends have fewer neighbours to tell what is wrong, which have to be right by then
    let last = fragments.len().saturating_sub(1);
    let ends = [0, last].into_iter().take(fragments.len());
    for index in (1..last).chain(ends) {
        let (Some(moof), Some(Some(original))) = (fragments.get(index), all.get(index)) else {
            continue;
        };
        let context = rules.context(&all, index, original, &known);
        let mut bytes = original.bytes.to_vec();
        let mut damage = Vec::new();
        let is_named = moof.kind == kind::MOOF;
        if !is_named && let Some(name) = bytes.get_mut(size_of::<u32>()..HEADER) {
            name.copy_from_slice(&kind::MOOF);
            damage.push("movie fragment: a box with a damaged name");
        }
        while damage.len() < MOST_PATCHES && !cancel.is_cancelled() {
            let Some((what, patch)) = next_patch(data, &mut bytes, &context, tracks) else {
                break;
            };
            let Some(byte) = bytes.get_mut(patch.offset) else { break };
            *byte = patch.value;
            damage.push(what);
        }
        if damage.is_empty() {
            continue;
        }
        let (offset, walk) = (original.offset, Walk::new(&bytes, &context));
        if let Some(Some(original)) = all.get_mut(index) {
            original.walk = walk;
        }
        let end = Boxes::new(&bytes, 0).next().and_then(Result::ok);
        bytes.truncate(end.map_or(bytes.len(), |found| HEADER + found.payload.len()));
        mended.insert(index, MendedFragment { bytes, offset, damage });
        if mended.len() >= MOST_FRAGMENTS {
            break;
        }
    }
    mended
}

/// What most fragments of the file keep to.
struct Rules {
    is_unusual: bool,
    are_packed: bool,
    have_joined_times: bool,
}

impl Rules {
    fn new(all: &[Option<Original<'_>>]) -> Self {
        let known = || all.iter().flatten();
        let clean = known().filter(|original| original.is_clean()).count();
        let strange = all.len() - clean;
        let packed = known().filter(|original| original.is_packed() == Some(true)).count();
        let loose = known().filter(|original| original.is_packed() == Some(false)).count();
        let mut ends: BTreeMap<u32, i64> = BTreeMap::new();
        let (mut joined, mut apart) = (0_usize, 0_usize);
        for original in known() {
            for part in &original.walk.parts {
                let Some((start, end)) = original.times(part.track) else {
                    ends.remove(&part.track);
                    continue;
                };
                match ends.insert(part.track, end) {
                    Some(before) if before == start => joined += 1,
                    Some(_) => apart += 1,
                    None => {}
                }
            }
        }
        Self {
            is_unusual: strange > FEW && strange >= clean,
            are_packed: packed > 0 && packed >= loose,
            have_joined_times: joined > 0 && joined >= apart,
        }
    }

    fn context<'c>(
        &self,
        all: &[Option<Original<'_>>],
        index: usize,
        original: &Original<'_>,
        tracks: &'c [KnownTrack],
    ) -> Context<'c> {
        /// Fragments looked at on either side.
        const NEAR: usize = 8;
        let mut context = Context {
            tracks,
            offset: original.offset,
            media: original.media.clone().filter(|_| self.are_packed),
            ..Context::default()
        };
        let before = || all.get(..index).unwrap_or_default().iter().rev().take(NEAR);
        let behind = || all.get(index + 1..).unwrap_or_default().iter().take(NEAR);
        for track in tracks {
            let of_track = |other: &Original<'_>| {
                let part = other.walk.parts.iter().find(|part| part.track == track.id);
                part.filter(|_| other.is_clean()).map(|part| part.usual)
            };
            let usual = before().chain(behind()).flatten().find_map(of_track);
            if let Some(usual) = usual {
                context.usual.insert(track.id, usual);
            }
            if self.have_joined_times {
                // a fragment that cannot be read may have had the track
                let clean = |other: &&Option<Original<'_>>| other.as_ref().is_some_and(Original::is_clean);
                let before = before()
                    .take_while(clean)
                    .flatten()
                    .find_map(|other| other.times(track.id));
                let behind = behind()
                    .take_while(clean)
                    .flatten()
                    .find_map(|other| other.times(track.id));
                let times = Times {
                    before: before.map(|(_, end)| end),
                    after: behind.map(|(start, _)| start),
                };
                context.times.insert(track.id, times);
            }
        }
        context
    }
}

/// The byte that is most likely wrong, with what it is right for.
fn next_patch(
    data: &[u8],
    bytes: &mut [u8],
    context: &Context<'_>,
    tracks: &[Mp4Track<'_>],
) -> Option<(&'static str, Patch)> {
    let before = Walk::new(bytes, context);
    let what = before.first?;
    let mut patches = before.patches;
    for place in &before.places {
        names(bytes, place, &mut patches);
        sizes(bytes, place, &mut patches);
    }
    for (run, end) in &before.misfits {
        resize(data, bytes, run, *end, tracks, &mut patches);
    }
    let (rank, patch) = only_best(bytes, &patches, |bytes, changed_bits| {
        let walk = Walk::new(bytes, context);
        Rank {
            problems: walk.problems,
            places: Reverse(walk.places.len()),
            odd: walk.odd,
            changed_bits,
        }
    })?;
    (rank.problems < before.problems).then_some((what, patch))
}

fn name_at(bytes: &[u8], at: usize) -> Option<FourCc> {
    bytes.get(at..)?.first_chunk().copied()
}

/// Names of boxes that differ in a byte from the one at this place.
fn names(bytes: &[u8], place: &Place, patches: &mut Vec<Patch>) {
    let at = place.offset + size_of::<u32>();
    let Some(found) = name_at(bytes, at) else { return };
    let legal = place.level.boxes().iter();
    let right = legal.filter_map(|name| only_difference(name, &found));
    patches.extend(right.map(|(byte, value)| Patch {
        offset: at + byte,
        value,
    }));
}

/// Sizes that differ in a byte from the one at this place and lead to something that can stand there.
fn sizes(bytes: &[u8], place: &Place, patches: &mut Vec<Patch>) {
    let Some(found) = name_at(bytes, place.offset) else {
        return;
    };
    let leads_on = |size: u32| {
        let end = place.offset + size as usize;
        let is_sibling = || name_at(bytes, end + 4).is_some_and(|name| place.level.boxes().contains(&name));
        size as usize >= HEADER && (end == place.end || end < place.end && is_sibling())
    };
    for at in 0..found.len() {
        for value in 0..=u8::MAX {
            let mut size = found;
            if let Some(byte) = size.get_mut(at)
                && mem::replace(byte, value) != value
                && leads_on(u32::from_be_bytes(size))
            {
                let offset = place.offset + at;
                patches.push(Patch { offset, value });
            }
        }
    }
}

/// The size of a sample, or what tells of all of them, with which a run ends where it should.
fn resize(data: &[u8], bytes: &[u8], run: &Data, end: u64, tracks: &[Mp4Track<'_>], patches: &mut Vec<Patch>) {
    const COUNT_AT: usize = HEADER + size_of::<u32>();
    let mut set = |at: usize, right: u64| {
        let right = u32::try_from(right).ok().map(u32::to_be_bytes);
        if let (Some(right), Some(found)) = (right, name_at(bytes, at))
            && let Some((byte, value)) = only_difference(&right, &found)
        {
            let offset = at + byte;
            patches.push(Patch { offset, value });
        }
    };
    let available = end - run.range.start;
    if run.flags & run_flag::SIZE == 0 {
        let size = (run.range.end - run.range.start) / u64::from(run.count.max(1));
        if let Some(count) = available.checked_div(size) {
            set(run.at + COUNT_AT, count);
        }
        if let Some(at) = run.size_at {
            set(at, available / u64::from(run.count.max(1)));
        }
        return;
    }
    let places: Vec<usize> = run.size_places().collect();
    let sizes: Vec<u32> = places.iter().filter_map(|&place| be32(bytes, place)).collect();
    let distance = end.wrapping_sub(run.range.end).cast_signed();
    let track = tracks.iter().find(|track| track.info.id == run.track);
    if let Some((sample, size)) = track.and_then(|track| wrong_size(data, track, run.range.start, &sizes, distance))
        && let Some(&place) = places.get(sample)
    {
        set(place, size.into());
    }
}

/// The only sample with which most samples have the form of their codec when it is longer by the distance.
#[cfg(feature = "repair")]
fn wrong_size(data: &[u8], track: &Mp4Track<'_>, start: u64, sizes: &[u32], distance: i64) -> Option<(usize, u32)> {
    let mut has_form = super::super::relink::form_of(data, &track.info)?;
    let mut places = Vec::with_capacity(sizes.len());
    let mut at = start;
    for &size in sizes {
        places.push(at..at + u64::from(size));
        at += u64::from(size);
    }
    let in_front: Vec<bool> = places.iter().map(|place| has_form(place.clone())).collect();
    let moved = places.iter().map(|place| {
        let start = place.start.checked_add_signed(distance)?;
        Some(start..place.end.checked_add_signed(distance)?)
    });
    let behind: Vec<bool> = moved.map(|place| place.is_some_and(&mut has_form)).collect();
    let mut right_behind = behind.iter().filter(|&&is_right| is_right).count();
    let mut right_in_front = 0;
    let mut best: Option<(usize, usize, u32)> = None;
    let mut is_only_one = true;
    for (sample, &size) in sizes.iter().enumerate() {
        right_behind -= usize::from(behind.get(sample) == Some(&true));
        let resized = i64::from(size)
            .checked_add(distance)
            .and_then(|size| u32::try_from(size).ok());
        if let Some(resized) = resized.filter(|&resized| super::super::tree::differs_in_a_byte(size, resized))
            && let Some(place) = places.get(sample)
            && has_form(place.start..place.start + u64::from(resized))
        {
            let right = right_in_front + right_behind;
            if best.is_none_or(|(most, ..)| right > most) {
                best = Some((right, sample, resized));
                is_only_one = true;
            } else if best.is_some_and(|(most, ..)| right == most) {
                is_only_one = false;
            }
        }
        right_in_front += usize::from(in_front.get(sample) == Some(&true));
    }
    let (_, sample, size) = best.filter(|_| is_only_one)?;
    Some((sample, size))
}

/// Without the forms of the codecs nobody can tell which sample it is.
#[cfg(not(feature = "repair"))]
fn wrong_size(_: &[u8], _: &Mp4Track<'_>, _: u64, _: &[u32], _: i64) -> Option<(usize, u32)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{containers::mp4::Mp4Demuxer, limits::Limits};

    const DATA: &[u8] = include_bytes!("../../../../tests/corpus/mp4/dash.mp4");

    fn starts(data: &[u8]) -> Vec<usize> {
        let names = memchr::memmem::find_iter(data, &kind::MOOF);
        names.map(|name| name - size_of::<FourCc>()).collect()
    }

    fn mended(data: &[u8]) -> Vec<(usize, MendedFragment)> {
        let demuxer = Mp4Demuxer::new(data, Limits::default(), &Cancel::default()).unwrap();
        let fragments = starts(data).into_iter().map(|start| {
            let found = Boxes::new(&data[start..], start as u64).next();
            found.unwrap().unwrap()
        });
        let fragments: Vec<_> = fragments.collect();
        let mended = mend(data, &fragments, &demuxer.tracks, &Cancel::default());
        mended.into_iter().collect()
    }

    fn change(data: &mut [u8], at: usize, add: u32) {
        let place = data[at..].first_chunk_mut::<4>().unwrap();
        *place = (u32::from_be_bytes(*place) + add).to_be_bytes();
    }

    /// Where the times of a fragment are, as far as they matter in a short file.
    fn times(data: &[u8], fragment: usize) -> Vec<usize> {
        let end = fragment + be32(data, fragment).unwrap() as usize;
        let names = memchr::memmem::find_iter(&data[fragment..end], &kind::TFDT);
        names.map(|name| fragment + name + 12).collect()
    }

    #[test]
    fn whole_files_stay_as_they_are() {
        assert!(mended(DATA).is_empty());
        let fragments = starts(DATA);
        for lost in 1..fragments.len() {
            for tracks in [0..1, 1..2, 0..2] {
                let mut gap = DATA.to_vec();
                for &fragment in &fragments[lost..] {
                    for &time in &times(DATA, fragment)[tracks.clone()] {
                        change(&mut gap, time, 0x1400);
                    }
                }
                assert!(mended(&gap).is_empty(), "a gap in {tracks:?} in front of {lost}");
            }
        }
        for tick in 0..fragments.len() {
            let mut rounded = DATA.to_vec();
            change(&mut rounded, times(DATA, fragments[tick])[0], 1);
            assert!(mended(&rounded).is_empty(), "rounded time in {tick}");
        }
    }

    #[test]
    fn a_time_between_two_others_is_corrected() {
        let fragments = starts(DATA);
        let time = times(DATA, fragments[1])[0];
        let mut data = DATA.to_vec();
        data[time - 1] ^= 0x10;
        let mended = mended(&data);
        let [(1, fragment)] = &mended[..] else {
            panic!("{mended:?}")
        };
        let end = fragments[1] + fragment.bytes.len();
        assert!(fragment.bytes == DATA[fragments[1]..end]);
    }
}
