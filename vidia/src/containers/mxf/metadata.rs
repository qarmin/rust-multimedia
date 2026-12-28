//! Partitions and the header metadata (SMPTE ST 377-1 sections 7 and 9, annexes A, B and F): which tracks there are and
//! where the essence of each lies.

use std::collections::BTreeMap;

use super::{
    descriptor::{self, Described},
    klv::{Kind, Klv, elements, items},
};
use crate::{
    error::Result,
    limits::Cancel,
    media::{TimeBase, Track, TrackKind},
    reader::ByteReader,
    seconds::as_duration,
};

/// More items of sets than any program writes; what comes behind them is not needed.
const MOST_ITEMS: usize = 1 << 20;
/// Packages, tracks and descriptors that count.
const MOST_TRACKS: usize = 1 << 10;

/// Set kinds of table 17.
const ESSENCE_CONTAINER_DATA: u8 = 0x23;
const SOURCE_PACKAGE: u8 = 0x37;
const TIMELINE_TRACK: u8 = 0x3B;
const MULTIPLE_DESCRIPTOR: u8 = 0x44;

/// Local tags, all of them assigned once and for all in annex H.
const INSTANCE: u16 = 0x3C0A;
const LINKED_PACKAGE: u16 = 0x2701;
pub(super) const BODY_STREAM: u16 = 0x3F07;
const PACKAGE_NAME: u16 = 0x4401;
const PACKAGE_TRACKS: u16 = 0x4403;
const PACKAGE_DESCRIPTOR: u16 = 0x4701;
const TRACK_ID: u16 = 0x4801;
const TRACK_NUMBER: u16 = 0x4804;
const TRACK_SEQUENCE: u16 = 0x4803;
const EDIT_RATE: u16 = 0x4B01;
const ORIGIN: u16 = 0x4B02;
const COMPONENT_DURATION: u16 = 0x0202;
const SUB_DESCRIPTORS: u16 = 0x3F01;
const LINKED_TRACK: u16 = 0x3006;
const CONTAINER_DURATION: u16 = 0x3002;

/// The pack in front of every partition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Partition {
    /// What it says is final.
    pub(super) is_closed: bool,
    /// Places in the file relative to the first partition, zero when they are not known.
    pub(super) previous: u64,
    pub(super) footer: u64,
    /// Bytes from the primer to the end of the header metadata.
    pub(super) metadata_size: u64,
    /// How much of its container lies in the partitions before.
    pub(super) body_offset: u64,
    /// Which container has essence here, zero for none.
    pub(super) body: u32,
}

impl Partition {
    pub(super) fn parse(file: &[u8], klv: &Klv) -> Result<Self> {
        const VERSION_AND_GRID: usize = 8;
        const STATUS_AT: usize = 14;
        let mut reader = ByteReader::new(klv.data(file), klv.value as u64, "MXF partition");
        reader.skip(VERSION_AND_GRID)?;
        let _this = reader.u64_be()?;
        let previous = reader.u64_be()?;
        let footer = reader.u64_be()?;
        let metadata_size = reader.u64_be()?;
        let _index_size = reader.u64_be()?;
        let _index = reader.u32_be()?;
        let status = file.get(klv.start + STATUS_AT).copied().unwrap_or(0);
        Ok(Self {
            // closed is 2 or, when it is complete as well, 4
            is_closed: matches!(status, 2 | 4),
            previous,
            footer,
            metadata_size,
            body_offset: reader.u64_be()?,
            body: reader.u32_be()?,
        })
    }
}

/// One set of the header metadata.
#[derive(Debug, Clone)]
pub(super) struct Set<'a> {
    kind: u8,
    items: Vec<(u16, &'a [u8])>,
}

impl<'a> Set<'a> {
    pub(super) fn get(&self, tag: u16) -> Option<&'a [u8]> {
        self.items.iter().find(|(own, _)| *own == tag).map(|(_, value)| *value)
    }

    fn array<const N: usize>(&self, tag: u16) -> Option<[u8; N]> {
        self.get(tag)?.first_chunk().copied()
    }

    pub(super) fn number(&self, tag: u16) -> Option<u32> {
        self.array(tag).map(u32::from_be_bytes)
    }

    fn long(&self, tag: u16) -> Option<i64> {
        self.array(tag).map(i64::from_be_bytes)
    }

    /// Two numbers above zero, as all rates are.
    pub(super) fn ratio(&self, tag: u16) -> Option<(u32, u32)> {
        let part = |bytes: &[u8; 4]| {
            let number = u32::try_from(i32::from_be_bytes(*bytes)).ok();
            number.filter(|&number| number > 0)
        };
        let (upper, rest) = self.get(tag)?.split_first_chunk()?;
        part(upper).zip(part(rest.first_chunk()?))
    }

    pub(super) fn has_any(&self, tags: std::ops::RangeInclusive<u16>) -> bool {
        self.items.iter().any(|(tag, _)| tags.contains(tag))
    }

    /// The set that an item points at.
    fn refers_to<'s, 'd>(&self, tag: u16, sets: &'s Sets<'d>) -> Option<&'s Set<'d>> {
        let id: Id = self.array(tag)?;
        sets.get(&id)
    }

    /// Sets that a batch or an array points at.
    fn references(&self, tag: u16) -> impl Iterator<Item = Id> + use<'a> {
        let (size, rest) = self.get(tag).and_then(elements).unwrap_or((1, &[][..]));
        rest.chunks_exact(size)
            .filter_map(|element| element.first_chunk().copied())
    }
}

/// `InstanceUID` of a set.
type Id = [u8; 16];
type Package = [u8; 32];
type Sets<'a> = BTreeMap<Id, Set<'a>>;

/// Where the packets of a track are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Source {
    /// The container, as the partitions name it; zero for whatever comes.
    pub(super) body: u32,
    /// The last four bytes of its keys.
    pub(super) number: u32,
    /// Edit units in front of the moment zero.
    pub(super) origin: i64,
    /// Edit units in all, when they are known.
    pub(super) length: Option<i64>,
    pub(super) described: Described,
    /// Whether a single element has all of it.
    pub(super) is_clip: bool,
}

/// The sets between the pack of a partition and the index or essence behind it.
fn read_sets<'a>(file: &'a [u8], from: usize, cancel: &Cancel) -> Result<Sets<'a>> {
    let mut sets = Sets::new();
    let mut position = from;
    let mut room = MOST_ITEMS;
    while let Some(klv) = Klv::parse(file, position).filter(|_| room > 0) {
        cancel.check()?;
        match klv.kind {
            Kind::Partition | Kind::Essence(_) | Kind::Index { .. } | Kind::RandomIndex => break,
            Kind::Set { kind, lengths } => {
                let set = Set {
                    kind,
                    items: items(klv.data(file), lengths).take(room).collect(),
                };
                room = room.saturating_sub(set.items.len().max(1));
                if let Some(id) = set.array(INSTANCE) {
                    sets.insert(id, set);
                }
            }
            Kind::Primer | Kind::Fill | Kind::Other => {}
        }
        position = klv.end;
    }
    Ok(sets)
}

/// The tracks that the metadata at this place describe, and where they are. `from` is the end of the pack of a partition.
pub(super) fn read_tracks(file: &[u8], from: usize, cancel: &Cancel) -> Result<Vec<(Track, Source)>> {
    let sets = read_sets(file, from, cancel)?;
    let bodies: BTreeMap<Package, u32> = sets
        .values()
        .filter(|set| set.kind == ESSENCE_CONTAINER_DATA)
        .filter_map(|set| Some((set.array(LINKED_PACKAGE)?, set.number(BODY_STREAM)?)))
        .collect();
    let mut tracks = Vec::new();
    for package in sets.values().filter(|set| set.kind == SOURCE_PACKAGE) {
        let name: Option<Package> = package.array(PACKAGE_NAME);
        let body = name.and_then(|name| bodies.get(&name).copied());
        // packages without a container tell where the material came from, a tape or another file
        if body.is_none() && !bodies.is_empty() {
            continue;
        }
        let Some(root) = package.refers_to(PACKAGE_DESCRIPTOR, &sets) else {
            continue;
        };
        for id in package.references(PACKAGE_TRACKS).take(MOST_TRACKS) {
            let track = sets.get(&id).filter(|set| set.kind == TIMELINE_TRACK);
            let found = track.and_then(|track| read_track(&sets, track, root));
            if let Some((mut track, mut source)) = found
                && tracks.len() < MOST_TRACKS
            {
                track.id = tracks.len() as u32 + 1;
                source.body = body.unwrap_or(0);
                tracks.push((track, source));
            }
        }
    }
    Ok(tracks)
}

/// `None` for tracks that have no essence, such as those of time codes.
fn read_track(sets: &Sets<'_>, track: &Set<'_>, root: &Set<'_>) -> Option<(Track, Source)> {
    let number = track.number(TRACK_NUMBER).filter(|&number| number != 0)?;
    let kind = descriptor::Item::of(number)?;
    let (rate, seconds) = track.ratio(EDIT_RATE)?;
    let origin = track.long(ORIGIN).unwrap_or(0).max(0);
    let descriptor = descriptor_of(sets, root, track.number(TRACK_ID), kind);
    let sequence = track.refers_to(TRACK_SEQUENCE, sets);
    let is_known = |&length: &i64| length >= 0;
    let length = sequence.and_then(|sequence| sequence.long(COMPONENT_DURATION).filter(is_known));
    let length = length.or_else(|| descriptor?.long(CONTAINER_DURATION).filter(is_known));
    let time_base = TimeBase::new(seconds, rate);
    let (kind, described) = descriptor::describe(kind, number, descriptor);
    let is_video = matches!(kind, TrackKind::Video(_));
    let track = Track {
        id: 0,
        kind,
        time_base,
        duration: length.map(|length| as_duration(time_base.seconds(length))),
        packet_count: None,
        byte_count: None,
        nominal_frame_rate: is_video.then(|| f64::from(rate) / f64::from(seconds)),
        codec_config: Vec::new(),
    };
    let source = Source {
        body: 0,
        number,
        origin,
        length: length.map(|length| length.saturating_add(origin)),
        described,
        is_clip: false,
    };
    Some((track, source))
}

/// The descriptor of one track: that of the package, or among several the one that names the track or is of its kind.
fn descriptor_of<'s, 'a>(
    sets: &'s Sets<'a>,
    root: &'s Set<'a>,
    track: Option<u32>,
    kind: descriptor::Item,
) -> Option<&'s Set<'a>> {
    if root.kind != MULTIPLE_DESCRIPTOR {
        return Some(root).filter(|root| kind.fits(root));
    }
    let parts: Vec<_> = root
        .references(SUB_DESCRIPTORS)
        .take(MOST_TRACKS)
        .filter_map(|id| sets.get(&id))
        .collect();
    let named = parts
        .iter()
        .find(|part| track.is_some() && part.number(LINKED_TRACK) == track);
    named.or_else(|| parts.iter().find(|part| kind.fits(part))).copied()
}
