//! Versions and counts, which follow from the sizes of their boxes, and how many samples a chunk has, which follows from the places of the
//! chunks.

use super::{
    super::boxes::{FourCc, be32, kind},
    Content, Damage, Node,
    names::{UNUSED, header_lengths, record_layout},
};

/// Whether damage of a single byte may have made one value out of the other.
pub(in super::super) fn differs_in_a_byte(a: u32, b: u32) -> bool {
    let differing = a.to_be_bytes().into_iter().zip(b.to_be_bytes());
    differing.filter(|(a, b)| a != b).count() == 1
}

pub(super) fn mend_leaf(leaf: &mut Node<'_>, damage: &mut Damage) {
    if let Some(lengths) = header_lengths(leaf.kind) {
        let version = lengths.iter().position(|&length| length == leaf.bytes().len());
        if let Some(version) = version
            && leaf.bytes().first().is_some_and(|&told| usize::from(told) != version)
        {
            leaf.set(0, &[version as u8]);
            damage.note("moov box: a header with a wrong version");
        }
    } else if leaf.kind == kind::ELST {
        mend_edits(leaf, damage);
    } else if let Some(layout) = record_layout(leaf.kind) {
        mend_count(leaf, layout, damage);
    }
}

const WRONG_COUNT: &str = "sample table: a wrong number of entries";

fn mend_count(table: &mut Node<'_>, (front, record): (usize, usize), damage: &mut Damage) {
    const SIZE_AT: usize = 4;
    let Some(room) = table.bytes().len().checked_sub(front) else {
        return;
    };
    let held = u32::try_from(room / record).unwrap_or(0);
    let count_at = front - 4;
    let Some(count) = table.field(count_at).filter(|_| room.is_multiple_of(record)) else {
        return;
    };
    if table.kind == kind::STSZ && table.field(SIZE_AT) != Some(0) {
        if held > 0 && count == held {
            table.set(SIZE_AT, &[0; 4]);
            damage.note("sample table: one size for samples that have their own");
        }
        return;
    }
    let is_surplus_used = || {
        let used = front + count as usize * record;
        let surplus = table.bytes().get(used..).unwrap_or_default();
        // some servers reserve room for longer tables
        let is_reserved = surplus
            .get(4..8)
            .is_some_and(|name| UNUSED.iter().any(|unused| unused == name));
        !is_reserved && surplus.iter().any(|&byte| byte != 0)
    };
    if (held > 0 || room == 0) && differs_in_a_byte(count, held) && (count > held || is_surplus_used()) {
        table.set(count_at, &held.to_be_bytes());
        damage.note(WRONG_COUNT);
    }
}

fn mend_edits(edits: &mut Node<'_>, damage: &mut Damage) {
    const FRONT: usize = 8;
    const RECORDS: [usize; 2] = [12, 20];
    let Some(room) = edits.bytes().len().checked_sub(FRONT).filter(|&room| room > 0) else {
        return;
    };
    let (Some(count), Some(&version)) = (edits.field(4), edits.bytes().first()) else {
        return;
    };
    let count_with = |record: usize| room.is_multiple_of(record).then_some((room / record) as u32);
    let told = RECORDS.get(usize::from(version)).and_then(|&record| count_with(record));
    if told == Some(count) {
        return;
    }
    let other = RECORDS.iter().position(|&record| count_with(record) == Some(count));
    if let Some(other) = other {
        edits.set(0, &[other as u8]);
    } else if let Some(told) = told.filter(|&told| differs_in_a_byte(told, count)) {
        edits.set(4, &told.to_be_bytes());
    } else {
        return;
    }
    damage.note("elst box: a wrong version or number of edits");
}

/// Sizes and places of the samples of a track, read from its boxes.
struct Chunks {
    /// Empty when all samples have the same size.
    sizes: Vec<u32>,
    size: u32,
    count: u32,
    places: Vec<u64>,
}

impl Chunks {
    fn read(tables: &Node<'_>) -> Option<Self> {
        let sizes = tables.child(kind::STSZ)?;
        let (size, count) = (sizes.field(4)?, sizes.field(8)?);
        let words = |node: &Node<'_>, front: usize| -> Vec<u32> {
            let (words, _) = node.bytes().get(front..).unwrap_or_default().as_chunks::<4>();
            words.iter().map(|word| u32::from_be_bytes(*word)).collect()
        };
        let places = if let Some(small) = tables.child(kind::STCO) {
            words(small, 8).into_iter().map(u64::from).collect()
        } else {
            let large = words(tables.child(kind::CO64)?, 8);
            let (pairs, _) = large.as_chunks::<2>();
            pairs
                .iter()
                .map(|&[high, low]| u64::from(high) << 32 | u64::from(low))
                .collect()
        };
        Some(Self {
            sizes: if size == 0 { words(sizes, 12) } else { Vec::new() },
            size,
            count,
            places,
        })
    }

    fn size_of(&self, sample: u32) -> Option<u64> {
        let size = if self.size > 0 {
            self.size
        } else {
            *self.sizes.get(sample as usize)?
        };
        (sample < self.count).then_some(u64::from(size))
    }

    /// Samples of each chunk, when they fill the room up to the next chunk of any track; the last one has what is left.
    fn samples_per_chunk(&self, starts: &[u64]) -> Option<Vec<u32>> {
        let mut sample = 0;
        let mut all = Vec::with_capacity(self.places.len());
        for (number, &place) in self.places.iter().enumerate() {
            if number + 1 == self.places.len() {
                all.push(self.count.checked_sub(sample).filter(|&left| left > 0)?);
                break;
            }
            let next = starts.partition_point(|&start| start <= place);
            let room = starts.get(next)?.checked_sub(place)?;
            let first = sample;
            let mut used = 0;
            while used < room {
                used += self.size_of(sample)?;
                sample += 1;
            }
            if used != room {
                return None;
            }
            all.push(sample - first);
        }
        Some(all)
    }
}

/// Samples of all chunks as the table tells, `None` when its runs are out of order.
fn samples_told(runs: &[[u32; 3]], chunks: usize) -> Option<u64> {
    let behind_all = chunks as u64 + 1;
    if runs.first()?.first() != Some(&1) {
        return None;
    }
    let ends = runs
        .iter()
        .skip(1)
        .map(|&[first, ..]| u64::from(first))
        .chain([behind_all]);
    runs.iter()
        .zip(ends)
        .try_fold(0_u64, |sum, (&[first, samples, _], end)| {
            let chunks = end.checked_sub(u64::from(first)).filter(|&chunks| chunks > 0)?;
            sum.checked_add(chunks.checked_mul(u64::from(samples))?)
        })
}

fn runs_of(table: &[u8]) -> Vec<[u32; 3]> {
    let (records, _) = table.get(8..).unwrap_or_default().as_chunks::<12>();
    let field = |record: &[u8; 12], at| be32(record, at).unwrap_or(0);
    records
        .iter()
        .map(|record| [0, 4, 8].map(|at| field(record, at)))
        .collect()
}

/// Lets chunks have the only description there is where they name one that nobody would count up to.
fn mend_numbers(tables: &mut Node<'_>, damage: &mut Damage) {
    const COUNT_AT: usize = 4;
    /// Sloppy muxers write a small wrong number.
    const MOST: u32 = 16;
    const FRONT: usize = 8;
    const RECORD: usize = 12;
    if tables.child(kind::STSD).and_then(|stsd| stsd.field(COUNT_AT)) != Some(1) {
        return;
    }
    let Some(table) = tables.child_mut(kind::STSC) else {
        return;
    };
    let runs = runs_of(table.bytes());
    if runs.iter().all(|&[.., description]| description <= MOST) {
        return;
    }
    for (run, _) in runs
        .iter()
        .enumerate()
        .filter(|(_, [.., description])| *description != 1)
    {
        table.set(FRONT + run * RECORD + 8, &1_u32.to_be_bytes());
    }
    damage.note("sample table: chunks with a wrong description");
}

/// Finds out how many samples each chunk has where the table of it cannot be right.
pub(super) fn mend_chunks(movie: &mut Node<'_>, damage: &mut Damage) {
    const TABLES: [FourCc; 3] = [kind::MDIA, kind::MINF, kind::STBL];
    /// One without edits of the codec has one description.
    const FIRST_DESCRIPTION: u32 = 1;
    let is_wrong = |track: &Node<'_>| {
        let tables = track.at(&TABLES)?;
        let chunks = tables
            .child(kind::STCO)
            .or_else(|| tables.child(kind::CO64))?
            .field(4)?;
        let sizes = tables.child(kind::STSZ)?;
        // programs of QuickTime count uncompressed sound in more than one way
        let samples = sizes.field(8).filter(|_| sizes.field(4) == Some(0))?;
        let runs = runs_of(tables.child(kind::STSC)?.bytes());
        let told = samples_told(&runs, chunks as usize);
        Some(samples > 0 && chunks > 0 && told != Some(u64::from(samples)))
    };
    let is_track = |node: &&mut Node<'_>| node.kind == kind::TRAK;
    for tables in movie
        .children_mut()
        .iter_mut()
        .filter_map(|track| track.at_mut(&TABLES))
    {
        mend_numbers(tables, damage);
    }
    if !movie.children().iter().any(|track| is_wrong(track) == Some(true)) {
        return;
    }
    let all: Vec<_> = movie
        .children()
        .iter()
        .map(|track| Chunks::read(track.at(&TABLES)?))
        .collect();
    let mut starts: Vec<_> = all
        .iter()
        .flatten()
        .flat_map(|chunks| chunks.places.iter().copied())
        .collect();
    starts.sort_unstable();
    let known = all.into_iter().zip(movie.children_mut());
    for (chunks, track) in known.filter(|(_, track)| is_track(track)) {
        if is_wrong(track) != Some(true) {
            continue;
        }
        let Some(samples) = chunks.and_then(|chunks| chunks.samples_per_chunk(&starts)) else {
            continue;
        };
        let Some(table) = track.at_mut(&TABLES).and_then(|tables| tables.child_mut(kind::STSC)) else {
            continue;
        };
        let old = runs_of(table.bytes());
        // which description a chunk has cannot be told from its size
        if old
            .iter()
            .filter(|[.., description]| *description != FIRST_DESCRIPTION)
            .count()
            > 1
        {
            continue;
        }
        table.content = Content::Bytes(write_runs(&samples).into());
        damage.note("sample table: chunks with a wrong number of samples");
    }
}

fn write_runs(samples: &[u32]) -> Vec<u8> {
    let mut records = Vec::new();
    let mut count = 0_u32;
    let mut first = 1_u32;
    for run in samples.chunk_by(|a, b| a == b) {
        for field in [first, run.first().copied().unwrap_or(0), 1] {
            records.extend(field.to_be_bytes());
        }
        first += run.len() as u32;
        count += 1;
    }
    let mut table = vec![0; 4];
    table.extend(count.to_be_bytes());
    table.extend(records);
    table
}
