//! An index of many files, so that not every pair has to be compared.

use alloc::{collections::BTreeMap, vec, vec::Vec};
use core::ops::Range;

use super::{
    CompareOptions, Fingerprint, Match,
    compare::{KEYS, MIN_VOTES, best_shifts, compare_at, keys, starts_of},
};
use crate::{
    control::{Cancel, Control, LongList, drop_elsewhere},
    error::Result,
};

/// Files are only compared when so many words have the same distance in both.
const MIN_WORDS: usize = 3;
/// A word that more files have is of no use, for example one of silence.
const MAX_PLACES: usize = 2000;
/// Distances that are collected at once, 256 MB of them. Files of a whole day have millions in common with each other.
const MOST_SHIFTS: usize = 1 << 25;

/// With fewer words only those that occur get a place in the table, because one for all of them takes longer to make than to compare some dozen files.
const FEW_WORDS: usize = KEYS / 16;

/// A place of a word: the file in the upper half, the place in it in the lower one.
type Posting = u64;

const fn posting(file: u32, place: u32) -> Posting {
    (file as u64) << u32::BITS | place as u64
}

const fn parts_of(posting: Posting) -> (u32, u32) {
    ((posting >> u32::BITS) as u32, posting as u32)
}

/// A file that has something in common with another one.
#[derive(Debug, Clone, PartialEq)]
pub struct Similar {
    /// Number that [`Index::new`] gave to it.
    pub file: usize,
    /// The longest part first; `first` is the place in the file that was looked for.
    pub matches: Vec<Match>,
}

/// Finds similar ones among many fingerprints.
#[derive(Debug, Clone, Default)]
pub struct Index {
    files: Vec<Fingerprint>,
    /// The keys that occur, in their order; `None` when `starts` has all keys.
    few_keys: Option<Vec<u32>>,
    /// Where the postings of each key begin, and at the end where the last ones end.
    starts: Vec<usize>,
    /// Those of a key follow each other in the order of the files.
    postings: LongList<Posting>,
}

impl Drop for Index {
    /// So that nobody waits for a gigabyte to be given back.
    fn drop(&mut self) {
        drop_elsewhere(core::mem::take(&mut self.files));
    }
}

impl Index {
    /// Files are numbered in their order.
    pub fn new(files: Vec<Fingerprint>, control: &Control) -> Result<Self> {
        let cancel = &control.cancel;
        // Made at once, because it knows how to be dropped.
        let mut made = Self {
            files,
            few_keys: None,
            starts: Vec::new(),
            postings: LongList::default(),
        };
        let files = &made.files;
        cancel.check()?;
        let bytes: u64 = files.iter().map(Fingerprint::bytes).sum();
        let words: usize = files.iter().map(|fingerprint| fingerprint.words.len()).sum();
        if words <= FEW_WORDS {
            let mut found = Vec::new();
            for (fingerprint, file) in files.iter().zip(0..) {
                let keys = keys(&fingerprint.words, cancel)?;
                found.extend(keys.into_iter().map(|(key, place)| (key, posting(file, place))));
            }
            control.report(bytes, bytes);
            // Stable, so that the postings of a key stay in the order of the files.
            found.sort_by_key(|&(key, _)| key);
            let mut few_keys = Vec::new();
            for (index, &(key, _)) in found.iter().enumerate() {
                if few_keys.last() != Some(&key) {
                    few_keys.push(key);
                    made.starts.push(index);
                }
            }
            made.starts.push(found.len());
            made.postings = found.into_iter().map(|(_, posting)| posting).collect::<Vec<_>>().into();
            made.few_keys = Some(few_keys);
            return Ok(made);
        }
        // The keys are made twice, because all of them together would take more memory than the index itself.
        let mut done = 0;
        let mut half_done = |fingerprint: &Fingerprint| {
            done += fingerprint.bytes();
            control.report(done / 2, bytes);
        };
        let mut starts = vec![0_usize; KEYS + 1];
        for fingerprint in files {
            cancel.check()?;
            for (key, _) in keys(&fingerprint.words, cancel)? {
                if let Some(count) = starts.get_mut(key as usize) {
                    *count += 1;
                }
            }
            half_done(fingerprint);
        }
        starts_of(&mut starts);
        let mut next = starts.clone();
        let mut postings = LongList::from(vec![0; starts.last().copied().unwrap_or(0)]);
        for (fingerprint, file) in files.iter().zip(0..) {
            cancel.check()?;
            for (key, place) in keys(&fingerprint.words, cancel)? {
                if let Some(next) = next.get_mut(key as usize) {
                    if let Some(to) = postings.get_mut(*next) {
                        *to = posting(file, place);
                    }
                    *next += 1;
                }
            }
            half_done(fingerprint);
        }
        made.starts = starts;
        made.postings = postings;
        Ok(made)
    }

    pub fn files(&self) -> &[Fingerprint] {
        &self.files
    }

    /// All files that share a part with a fingerprint, in the order of their numbers.
    pub fn search(&self, fingerprint: &Fingerprint, options: &CompareOptions) -> Result<Vec<Similar>> {
        self.search_from(fingerprint, 0, options)
    }

    /// Files behind one of the index that are similar to it; asked for every file, this gives each pair once.
    pub fn similar_behind(&self, file: usize, options: &CompareOptions) -> Result<Vec<Similar>> {
        self.files.get(file).map_or_else(
            || Ok(Vec::new()),
            |fingerprint| self.search_from(fingerprint, file + 1, options),
        )
    }

    fn postings_of(&self, key: u32) -> &[Posting] {
        let place = match &self.few_keys {
            Some(keys) => match keys.binary_search(&key) {
                Ok(place) => place,
                Err(_) => return &[],
            },
            None => key as usize,
        };
        let start = self.starts.get(place).copied().unwrap_or(0);
        let end = self.starts.get(place + 1).copied().unwrap_or(0);
        self.postings.get(start..end).unwrap_or_default()
    }

    fn search_from(&self, fingerprint: &Fingerprint, first: usize, options: &CompareOptions) -> Result<Vec<Similar>> {
        let cancel = &options.control.cancel;
        cancel.check()?;
        let keys = keys(&fingerprint.words, cancel)?;
        let bytes = fingerprint.bytes();
        let mut found = Vec::new();
        let batches = self.batches(&keys, first, cancel)?;
        let mut starts = vec![0; keys.len()];
        for (batch, done) in batches.iter().zip(1..) {
            for (file, shifts) in self.shifts_to(&keys, &mut starts, batch, cancel)? {
                cancel.check()?;
                if shifts.len() >= MIN_WORDS
                    && let Some(other) = self.files.get(file as usize)
                {
                    let shifts = best_shifts(shifts, cancel)?;
                    let matches = compare_at(fingerprint, other, &shifts, options, false)?;
                    if !matches.is_empty() {
                        found.push(Similar {
                            file: file as usize,
                            matches,
                        });
                    }
                }
            }
            options.control.report(bytes * done / batches.len() as u64, bytes);
        }
        found.sort_unstable_by_key(|similar| similar.file);
        Ok(found)
    }

    /// Files whose distances are collected together, mostly all from `first` on.
    fn batches(&self, keys: &[(u32, u32)], first: usize, cancel: &Cancel) -> Result<Vec<Range<usize>>> {
        let all = first..self.files.len();
        let most: usize = keys.iter().map(|&(key, _)| self.useful_postings_of(key).len()).sum();
        if most <= MOST_SHIFTS {
            return Ok(vec![all]);
        }
        let mut counts = vec![0; self.files.len()];
        for &(key, _) in keys {
            cancel.check()?;
            for &place in self.useful_postings_of(key) {
                if let Some(count) = counts.get_mut(parts_of(place).0 as usize) {
                    *count += 1;
                }
            }
        }
        let mut batches = Vec::new();
        let (mut start, mut sum) = (first, 0);
        for (file, count) in counts.into_iter().enumerate().skip(first) {
            if sum + count > MOST_SHIFTS && file > start {
                batches.push(start..file);
                (start, sum) = (file, 0);
            }
            sum += count;
        }
        batches.push(start..all.end);
        Ok(batches)
    }

    fn useful_postings_of(&self, key: u32) -> &[Posting] {
        let places = self.postings_of(key);
        if places.len() > MAX_PLACES { &[] } else { places }
    }

    /// Distances between equal words in each of the files, without those that too few words have. `starts` tells for each key where its postings go on behind the batch before.
    fn shifts_to(
        &self,
        keys: &[(u32, u32)],
        starts: &mut [u32],
        files: &Range<usize>,
        cancel: &Cancel,
    ) -> Result<BTreeMap<u32, LongList<i64>>> {
        let file_of = |posting: &Posting| parts_of(*posting).0 as usize;
        let mut found = Vec::with_capacity(keys.len());
        for (&(key, place), start) in keys.iter().zip(starts) {
            cancel.check()?;
            let places = self.useful_postings_of(key);
            if *start == 0 {
                *start = places.partition_point(|place| file_of(place) < files.start) as u32;
            }
            let places = places.get(*start as usize..).unwrap_or_default();
            let places = places
                .get(..places.partition_point(|place| file_of(place) < files.end))
                .unwrap_or_default();
            *start += places.len() as u32;
            found.push((i64::from(place), places));
        }
        let mut votes = Votes::new(found.iter().map(|(_, places)| places.len()).sum());
        for &(place, places) in &found {
            cancel.check()?;
            for (file, other) in places.iter().copied().map(parts_of) {
                votes.add(file, i64::from(other) - place);
            }
        }
        let mut shifts: BTreeMap<u32, LongList<i64>> = BTreeMap::new();
        for &(place, places) in &found {
            cancel.check()?;
            for (file, other) in places.iter().copied().map(parts_of) {
                let shift = i64::from(other) - place;
                if votes.may_be_enough(file, shift) {
                    shifts.entry(file).or_default().push(shift);
                }
            }
        }
        Ok(shifts)
    }
}

/// Counts roughly how many words have about the same distance in a file: several files and distances share a counter, so it may be too many, but never too few. Nearly all distances of a large index are chance, and only these few megabytes are touched for them.
struct Votes {
    counts: Vec<u8>,
    mask: usize,
}

impl Votes {
    const COUNTERS_FOR_EACH: usize = 8;
    const MOST_COUNTERS: usize = 1 << 24;
    /// An odd number that spreads the files over the counters.
    const SPREAD: usize = 0x9E37_79B1;

    fn new(shifts: usize) -> Self {
        let len = (shifts * Self::COUNTERS_FOR_EACH)
            .next_power_of_two()
            .min(Self::MOST_COUNTERS);
        Self {
            counts: vec![0; len],
            mask: len - 1,
        }
    }

    /// Distances next to each other have the same counter or neighbours.
    const fn counter(&self, file: u32, shift: i64) -> usize {
        (file as usize)
            .wrapping_mul(Self::SPREAD)
            .wrapping_add((shift >> 1) as usize)
            & self.mask
    }

    fn add(&mut self, file: u32, shift: i64) {
        let counter = self.counter(file, shift);
        if let Some(count) = self.counts.get_mut(counter) {
            *count = count.saturating_add(1);
        }
    }

    fn may_be_enough(&self, file: u32, shift: i64) -> bool {
        let counter = self.counter(file, shift);
        let count = |counter: usize| u32::from(self.counts.get(counter & self.mask).copied().unwrap_or(0));
        count(counter.wrapping_sub(1)) + count(counter) + count(counter + 1) >= MIN_VOTES
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_distance_with_enough_votes_is_left_out() {
        const FILES: u32 = 50;
        const SHIFTS: i64 = 40;
        let mut random = 1_u32;
        let mut next = |limit: u32| {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (random >> 16) % limit
        };
        let found: Vec<(u32, i64)> = (0..2000)
            .map(|_| (next(FILES), i64::from(next(SHIFTS as u32)) - SHIFTS / 2))
            .collect();
        let mut votes = Votes::new(found.len());
        for &(file, shift) in &found {
            votes.add(file, shift);
        }
        let mut left_out = 0;
        for &(file, shift) in &found {
            let near = |other: &&(u32, i64)| other.0 == file && other.1.abs_diff(shift) <= 1;
            let is_enough = found.iter().filter(near).count() >= MIN_VOTES as usize;
            assert!(!is_enough || votes.may_be_enough(file, shift));
            left_out += u32::from(!votes.may_be_enough(file, shift));
        }
        assert!(left_out > 0);
    }
}
