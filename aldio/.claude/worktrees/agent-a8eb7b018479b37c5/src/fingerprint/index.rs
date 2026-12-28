//! An index of many files, so that not every pair has to be compared.

use std::{collections::HashMap, ops::Range};

use super::{
    CompareOptions, Fingerprint, Match,
    compare::{KEYS, best_shifts, compare_at, keys, starts_of},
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
    /// Where the postings of each key begin, and at the end where the last ones end.
    starts: Vec<usize>,
    /// Those of a key follow each other in the order of the files.
    postings: LongList<Posting>,
}

impl Drop for Index {
    /// So that nobody waits for a gigabyte to be given back.
    fn drop(&mut self) {
        drop_elsewhere(std::mem::take(&mut self.files));
    }
}

impl Index {
    /// Files are numbered in their order.
    pub fn new(files: Vec<Fingerprint>, control: &Control) -> Result<Self> {
        let cancel = &control.cancel;
        // Made at once, because it knows how to be dropped.
        let mut made = Self {
            files,
            starts: Vec::new(),
            postings: LongList::default(),
        };
        let files = &made.files;
        cancel.check()?;
        let bytes: u64 = files.iter().map(Fingerprint::bytes).sum();
        let mut done = 0;
        let mut starts = vec![0_usize; KEYS + 1];
        let mut found = LongList::default();
        for (fingerprint, file) in files.iter().zip(0..) {
            cancel.check()?;
            for (key, place) in keys(&fingerprint.words, cancel)? {
                if let Some(count) = starts.get_mut(key as usize) {
                    *count += 1;
                }
                found.push((key, posting(file, place)));
            }
            done += fingerprint.bytes();
            control.report(done, bytes);
        }
        starts_of(&mut starts);
        let mut next = starts.clone();
        let mut postings = LongList::from(vec![0; found.len()]);
        for (index, &(key, posting)) in found.iter().enumerate() {
            cancel.check_step(index)?;
            if let Some(place) = next.get_mut(key as usize) {
                if let Some(to) = postings.get_mut(*place) {
                    *to = posting;
                }
                *place += 1;
            }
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
        let start = self.starts.get(key as usize).copied().unwrap_or(0);
        let end = self.starts.get(key as usize + 1).copied().unwrap_or(0);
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

    /// Distances between equal words in each of the files. `starts` tells for each key where its postings go on behind the batch before.
    fn shifts_to(
        &self,
        keys: &[(u32, u32)],
        starts: &mut [u32],
        files: &Range<usize>,
        cancel: &Cancel,
    ) -> Result<HashMap<u32, LongList<i64>>> {
        let mut shifts: HashMap<u32, LongList<i64>> = HashMap::new();
        let file_of = |posting: &Posting| parts_of(*posting).0 as usize;
        for (&(key, place), start) in keys.iter().zip(starts) {
            cancel.check()?;
            let places = self.useful_postings_of(key);
            if *start == 0 {
                *start = places.partition_point(|place| file_of(place) < files.start) as u32;
            }
            let places = places.iter().skip(*start as usize);
            let places = places.take_while(|place| file_of(place) < files.end);
            for (file, other) in places.copied().map(parts_of) {
                *start += 1;
                shifts
                    .entry(file)
                    .or_default()
                    .push(i64::from(other) - i64::from(place));
            }
        }
        Ok(shifts)
    }
}
