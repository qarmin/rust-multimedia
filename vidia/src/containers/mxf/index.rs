//! Where the partitions of a file begin, and the index tables in them (SMPTE ST 377-1 sections 7, 11 and 12).

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

use super::{
    klv::{Kind, Klv, elements, items},
    metadata::{BODY_STREAM, Partition},
};
use crate::{error::Result, limits::Cancel};

const INDEX_START: u16 = 0x3F0C;
const INDEX_DURATION: u16 = 0x3F0D;
const UNIT_BYTES: u16 = 0x3F05;
const INDEX_ENTRIES: u16 = 0x3F0A;
/// Partitions and segments of an index that count.
const MOST_PARTS: usize = 1 << 16;

/// The essence in one partition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stretch {
    /// How much of the container lies in the partitions before.
    offset: u64,
    /// Where it begins in the file.
    place: usize,
}

/// Tells where the edit units from one on are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Segment<'a> {
    start: i64,
    /// Zero when all edit units from the start on have the same size.
    length: i64,
    /// Zero when each has its own entry.
    unit_bytes: u32,
    /// Bytes of the container in front of it, `None` when a segment before does not tell its size. Only counts together
    /// with `unit_bytes`.
    offset: Option<u64>,
    entry_size: usize,
    entries: &'a [u8],
}

impl<'a> Segment<'a> {
    fn parse(items: impl Iterator<Item = (u16, &'a [u8])>) -> Option<(u32, Self)> {
        let mut body = 0;
        let mut segment = Self {
            start: 0,
            length: 0,
            unit_bytes: 0,
            offset: None,
            entry_size: 1,
            entries: &[],
        };
        for (tag, value) in items {
            match tag {
                BODY_STREAM => body = u32::from_be_bytes(*value.first_chunk()?),
                INDEX_START => segment.start = i64::from_be_bytes(*value.first_chunk()?),
                INDEX_DURATION => segment.length = i64::from_be_bytes(*value.first_chunk()?),
                UNIT_BYTES => segment.unit_bytes = u32::from_be_bytes(*value.first_chunk()?),
                INDEX_ENTRIES => (segment.entry_size, segment.entries) = elements(value).unwrap_or((1, &[][..])),
                _ => {}
            }
        }
        let is_sensible = segment.start >= 0 && segment.length >= 0;
        (is_sensible && (segment.unit_bytes > 0 || !segment.entries.is_empty())).then_some((body, segment))
    }

    /// Offset in the container of an edit unit counted from the start of the segment.
    fn offset_in_entry(&self, number: usize) -> Option<u64> {
        /// The offsets to the picture in the order of display and to the key picture, and flags.
        const STREAM_OFFSET_AT: usize = 3;
        let entry = self.entries.chunks_exact(self.entry_size).nth(number)?;
        let offset = entry.get(STREAM_OFFSET_AT..)?.first_chunk()?;
        Some(u64::from_be_bytes(*offset))
    }

    fn count(&self) -> usize {
        self.entries.len() / self.entry_size
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct Layout<'a> {
    /// Of all partitions that could be found, in the order of the file.
    pub(super) partitions: Vec<usize>,
    /// By container, in the order of their offsets.
    stretches: BTreeMap<u32, Vec<Stretch>>,
    /// By container, in the order of their starts.
    segments: BTreeMap<u32, Vec<Segment<'a>>>,
    /// Segments that were read, also those of partitions that repeat them.
    segments_read: usize,
}

impl<'a> Layout<'a> {
    /// `first` is the place of the header partition, from which all others are counted.
    pub(super) fn read(file: &'a [u8], first: usize, header: &Partition, cancel: &Cancel) -> Result<Self> {
        let mut places = partitions_of_random_index(file, first);
        if places.is_empty() {
            places = partitions_from_footer(file, first, header);
        }
        places.insert(first);
        let mut layout = Self::default();
        for place in places {
            cancel.check()?;
            layout.add(file, place, cancel)?;
        }
        for stretches in layout.stretches.values_mut() {
            stretches.sort_by_key(|stretch| stretch.offset);
        }
        for segments in layout.segments.values_mut() {
            sort_segments(segments);
            add_up(segments);
        }
        Ok(layout)
    }

    fn add(&mut self, file: &'a [u8], place: usize, cancel: &Cancel) -> Result<()> {
        let pack = Klv::parse(file, place).filter(|klv| klv.kind == Kind::Partition);
        let Some((pack, partition)) = pack.and_then(|klv| Some((klv, Partition::parse(file, &klv).ok()?))) else {
            return Ok(());
        };
        self.partitions.push(place);
        let mut position = pack.end;
        if let Some(fill) = Klv::parse(file, position).filter(|klv| klv.kind == Kind::Fill) {
            position = fill.end;
        }
        position = position.saturating_add(usize::try_from(partition.metadata_size).unwrap_or(usize::MAX));
        while let Some(klv) = Klv::parse(file, position).filter(|_| self.segments_read < MOST_PARTS) {
            cancel.check()?;
            self.segments_read += 1;
            match klv.kind {
                Kind::Index { lengths } => {
                    if let Some((body, segment)) = Segment::parse(items(klv.data(file), lengths)) {
                        self.segments.entry(body).or_default().push(segment);
                    }
                }
                Kind::Fill => {}
                _ => break,
            }
            position = klv.end;
        }
        if partition.body != 0 {
            self.stretches.entry(partition.body).or_default().push(Stretch {
                offset: partition.body_offset,
                place: position,
            });
        }
        Ok(())
    }

    /// Where the first essence of a container is.
    pub(super) fn start_of(&self, body: u32) -> Option<usize> {
        self.stretches.get(&body)?.first().map(|stretch| stretch.place)
    }

    /// Offset of an edit unit in its container.
    pub(super) fn offset_of(&self, body: u32, unit: i64) -> Option<u64> {
        let segments = self.segments.get(&body)?;
        let behind = segments.partition_point(|segment| segment.start <= unit);
        let segment = segments.get(behind.checked_sub(1)?)?;
        let number = u64::try_from(unit.checked_sub(segment.start)?).ok()?;
        if segment.unit_bytes == 0 {
            return segment.offset_in_entry(usize::try_from(number).ok()?);
        }
        if segment.length > 0 && number >= segment.length as u64 {
            return None;
        }
        segment
            .offset?
            .checked_add(number.checked_mul(segment.unit_bytes.into())?)
    }

    /// Place of an edit unit in the file.
    pub(super) fn place_of(&self, body: u32, unit: i64) -> Option<usize> {
        let offset = self.offset_of(body, unit)?;
        let stretches = self.stretches.get(&body)?;
        let behind = stretches.partition_point(|stretch| stretch.offset <= offset);
        let stretch = stretches.get(behind.checked_sub(1)?)?;
        let inside = usize::try_from(offset - stretch.offset).ok()?;
        stretch.place.checked_add(inside)
    }

    /// Edit units up to the end of the index, `None` when it does not tell where it ends.
    pub(super) fn count(&self, body: u32) -> Option<i64> {
        let last = self.segments.get(&body)?.last()?;
        let length = if last.unit_bytes == 0 {
            i64::try_from(last.count()).ok()?
        } else {
            Some(last.length).filter(|&length| length > 0)?
        };
        last.start.checked_add(length)
    }

    /// The first edit unit that begins at this place of the file or behind it, and its place.
    pub(super) fn first_from(&self, body: u32, place: usize) -> Option<(i64, usize)> {
        let (mut low, mut high) = (0, self.count(body)?);
        while low < high {
            let middle = low.midpoint(high);
            if self.place_of(body, middle)? < place {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        Some((low, self.place_of(body, low)?))
    }
}

/// A footer repeats what the partitions before it have, which may have been written when less was known.
fn sort_segments(segments: &mut Vec<Segment<'_>>) {
    segments.sort_by_key(|segment| (segment.start, Reverse(segment.count())));
    segments.dedup_by_key(|segment| segment.start);
}

/// Sets the offsets of segments whose edit units have the same size, which follow from the sizes of those before.
fn add_up(segments: &mut [Segment<'_>]) {
    let mut offset = Some(0_u64);
    for segment in segments {
        segment.offset = offset;
        let bytes = u64::from(segment.unit_bytes).checked_mul(segment.length as u64);
        offset = offset
            .zip(bytes.filter(|&bytes| bytes > 0))
            .and_then(|(offset, bytes)| offset.checked_add(bytes));
    }
}

/// The table behind the last partition, which many files have. Empty when there is none.
fn partitions_of_random_index(file: &[u8], first: usize) -> BTreeSet<usize> {
    /// Number of the container and place of a partition.
    const PAIR: usize = 12;
    let table = || {
        let length = u32::from_be_bytes(*file.last_chunk()?);
        let start = file.len().checked_sub(usize::try_from(length).ok()?)?;
        let table = Klv::parse(file, start).filter(|klv| klv.kind == Kind::RandomIndex)?;
        Some(table.data(file))
    };
    let pairs = table().unwrap_or_default().as_chunks::<PAIR>().0;
    pairs
        .iter()
        .take(MOST_PARTS)
        .filter_map(|pair| {
            let place = u64::from_be_bytes(*pair.last_chunk()?);
            first.checked_add(usize::try_from(place).ok()?)
        })
        .collect()
}

/// Every partition names the one before it, and the first one names the last.
fn partitions_from_footer(file: &[u8], first: usize, header: &Partition) -> BTreeSet<usize> {
    let mut places = BTreeSet::new();
    let mut next = header.footer;
    while next != 0 && places.len() < MOST_PARTS {
        let place = usize::try_from(next).ok().and_then(|next| first.checked_add(next));
        let Some(place) = place.filter(|&place| place < file.len()) else {
            break;
        };
        let pack = Klv::parse(file, place).filter(|klv| klv.kind == Kind::Partition);
        let Some(partition) = pack.and_then(|klv| Partition::parse(file, &klv).ok()) else {
            break;
        };
        places.insert(place);
        // places only fall, so that a circle ends
        next = Some(partition.previous)
            .filter(|&previous| previous < next)
            .unwrap_or(0);
    }
    places
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_longest_of_repeated_segments_counts() {
        const ENTRY: usize = 11;
        static ENTRIES: [u8; 9 * ENTRY] = [0; 9 * ENTRY];
        let segment = |start, count: usize| Segment {
            start,
            length: count as i64,
            unit_bytes: 0,
            offset: None,
            entry_size: ENTRY,
            entries: &ENTRIES[..count * ENTRY],
        };
        let mut segments = vec![
            segment(5, 2),
            segment(0, 1),
            segment(0, 5),
            segment(5, 9),
            segment(0, 3),
        ];
        sort_segments(&mut segments);
        assert_eq!(segments, [segment(0, 5), segment(5, 9)]);
    }

    #[test]
    fn segments_of_equal_units_follow_each_other() {
        const BODY: u32 = 1;
        let segment = |start, length, unit_bytes| Segment {
            start,
            length,
            unit_bytes,
            offset: None,
            entry_size: 1,
            entries: &[],
        };
        let mut segments = vec![segment(0, 10, 100), segment(10, 0, 7), segment(20, 5, 3)];
        add_up(&mut segments);
        assert_eq!(
            [0, 1, 2].map(|index: usize| segments[index].offset),
            [Some(0), Some(1000), None]
        );
        let layout = Layout {
            segments: BTreeMap::from([(BODY, segments)]),
            ..Layout::default()
        };
        let offsets = [9, 10, 12, 20].map(|unit| layout.offset_of(BODY, unit));
        assert_eq!(offsets, [Some(900), Some(1000), Some(1014), None]);
    }
}
