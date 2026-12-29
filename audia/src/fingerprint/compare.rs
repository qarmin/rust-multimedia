//! Finds the parts of two fingerprints that belong to the same sound.

use alloc::{vec, vec::Vec};
use core::{ops::Range, time::Duration};

use super::{Fingerprint, classifiers::SILENT_WORD, range_of};
use crate::{
    control::{Cancel, Control, LongList},
    error::Result,
};

/// Bits of a word by which equal places are found; the others may differ.
const KEY_SHIFT: u32 = 12;
pub(super) const KEYS: usize = 1 << (u32::BITS - KEY_SHIFT);
/// Shifts that are looked at closely.
const MAX_SHIFTS: usize = 12;
/// Fewer equal words may happen by chance.
pub(super) const MIN_VOTES: u32 = 3;
/// Words on both sides over which differing bits are averaged.
const SMOOTHING: usize = 8;
const BITS: f32 = 32.0;
const DEFAULT_MAX_DIFFERENCE: f32 = 9.5;
/// A word that a file repeats more often tells nothing about the place.
const MAX_REPEATS: usize = 32;
/// Entries that are sorted at once; longer lists are counted instead, which can be stopped.
const MOST_SORTED: usize = 1 << 16;

/// What counts as a common part.
#[derive(Debug, Clone)]
pub struct CompareOptions {
    pub control: Control,
    /// Parts with less sound are left out. Of files that are shorter than twice this, half of the shorter one is enough.
    pub min_duration: Duration,
    /// Bits of the 32 of a word that may differ on average. Different sound differs in 16, the same one in another format in 1 to 4, with much more bass or very low bit rates in up to 9.
    pub max_difference: f32,
    /// Search parts as with the default of `max_difference`, then leave out those that differ more as a whole. The limit then tells how much a copy may have been changed, like one for the score of a segment in Chromaprint. Otherwise a part is cut where a window of it is above the limit, so a strict one finds the best pieces of a changed copy.
    pub is_whole_part_limited: bool,
}

impl Default for CompareOptions {
    fn default() -> Self {
        Self {
            control: Control::default(),
            min_duration: Fingerprint::STEP.saturating_mul(40),
            max_difference: DEFAULT_MAX_DIFFERENCE,
            is_whole_part_limited: false,
        }
    }
}

impl CompareOptions {
    fn searched(&self) -> Self {
        Self {
            max_difference: self.max_difference.max(DEFAULT_MAX_DIFFERENCE),
            ..self.clone()
        }
    }

    fn min_words(&self) -> usize {
        self.min_duration
            .as_nanos()
            .div_ceil(Fingerprint::STEP.as_nanos().max(1))
            .try_into()
            .unwrap_or(usize::MAX)
    }
}

/// A part that two files have in common.
#[derive(Debug, Clone, PartialEq)]
pub struct Match {
    /// Where it is in the first file.
    pub first: Range<Duration>,
    pub second: Range<Duration>,
    /// 1 for equal fingerprints, 0 for sound that has nothing in common.
    pub similarity: f32,
    /// Bits of the 32 of a word that differ on average, what [`CompareOptions::max_difference`] limits.
    pub difference: f32,
}

impl Match {
    pub fn duration(&self) -> Duration {
        self.first.end.saturating_sub(self.first.start)
    }

    /// How much of the first file is in the second. Places that several parts share count once.
    pub fn total_duration(matches: &[Self]) -> Duration {
        let mut places: Vec<_> = matches.iter().map(|found| found.first.clone()).collect();
        places.sort_by_key(|place| place.start);
        let mut covered = Duration::ZERO;
        let mut end = Duration::ZERO;
        for place in places {
            covered += place.end.saturating_sub(place.start.max(end));
            end = end.max(place.end);
        }
        covered
    }
}

/// The same in words.
#[derive(Debug, Clone, PartialEq)]
struct Part {
    first: usize,
    second: usize,
    len: usize,
    errors: f32,
}

/// Parts that both have in common, the longest first; [`Shared`](super::Shared) makes a verdict of them. Silence is never a common part. A second place of the same sound counts only when it is about as long.
pub fn compare(first: &Fingerprint, second: &Fingerprint, options: &CompareOptions) -> Result<Vec<Match>> {
    options.control.cancel.check()?;
    let shifts = shifts(&first.words, &second.words, &options.control.cancel)?;
    compare_at(first, second, &shifts, options, true)
}

/// Looks only at the given shifts: words to add to a place in the first for the one in the second.
pub(super) fn compare_at(
    first: &Fingerprint,
    second: &Fingerprint,
    shifts: &[i64],
    options: &CompareOptions,
    has_progress: bool,
) -> Result<Vec<Match>> {
    let bytes = (first.words.len() + second.words.len()) as u64 * u64::from(u32::BITS / u8::BITS);
    let widened;
    let search = if options.is_whole_part_limited {
        widened = options.searched();
        &widened
    } else {
        options
    };
    let mut parts = Vec::new();
    for (&shift, index) in shifts.iter().zip(1..) {
        parts.extend(parts_at(&first.words, &second.words, shift, search)?);
        if has_progress {
            options.control.report(bytes * index / shifts.len() as u64, bytes);
        }
    }
    parts.sort_by(|a, b| b.len.cmp(&a.len).then(a.errors.total_cmp(&b.errors)));
    let mut kept: Vec<Part> = Vec::new();
    for part in parts {
        options.control.cancel.check()?;
        let covers = |other: &Part| {
            let overlap = (part.first + part.len)
                .min(other.first + other.len)
                .saturating_sub(part.first.max(other.first));
            let overlap_second = (part.second + part.len)
                .min(other.second + other.len)
                .saturating_sub(part.second.max(other.second));
            overlap.max(overlap_second) * 2 > part.len
        };
        if !kept.iter().any(covers) {
            kept.push(part);
        }
    }
    let matches = kept.iter().map(|part| Match {
        first: range_of(part.first, part.len),
        second: range_of(part.second, part.len),
        similarity: (1.0 - 2.0 * part.errors / BITS).clamp(0.0, 1.0),
        difference: part.errors,
    });
    Ok(matches
        .filter(|found| !options.is_whole_part_limited || found.difference <= options.max_difference)
        .collect())
}

/// Words by which a place is found, each with its place, in their order; repeated ones and silence are left out.
pub(super) fn keys(words: &[u32], cancel: &Cancel) -> Result<Vec<(u32, u32)>> {
    let mut keys = Vec::with_capacity(words.len());
    let mut last = None;
    for (index, (&word, place)) in words.iter().zip(0_u32..).enumerate() {
        cancel.check_step(index)?;
        let key = word >> KEY_SHIFT;
        if last != Some(key) {
            keys.push((key, place));
        }
        last = Some(key);
    }
    if keys.len() <= MOST_SORTED {
        keys.sort_unstable();
    } else {
        keys = sort_long(keys, cancel)?;
    }
    let mut kept = Vec::with_capacity(keys.len());
    for (index, group) in keys.chunk_by(|a, b| a.0 == b.0).enumerate() {
        cancel.check_step(index)?;
        if group.len() <= MAX_REPEATS {
            kept.extend_from_slice(group);
        }
    }
    Ok(kept)
}

/// Sorts by the key and leaves the order of equal ones as it is.
fn sort_long(mut keys: Vec<(u32, u32)>, cancel: &Cancel) -> Result<Vec<(u32, u32)>> {
    const DIGIT_BITS: u32 = 10;
    const DIGITS: usize = 1 << DIGIT_BITS;
    const _: () = assert!(DIGITS * DIGITS == KEYS);
    let mut sorted = vec![(0, 0); keys.len()];
    for shift in [0, DIGIT_BITS] {
        let digit = |key: u32| (key >> shift) as usize % DIGITS;
        let mut places = [0; DIGITS];
        for (index, &(key, _)) in keys.iter().enumerate() {
            cancel.check_step(index)?;
            if let Some(count) = places.get_mut(digit(key)) {
                *count += 1;
            }
        }
        starts_of(&mut places);
        for (index, &entry) in keys.iter().enumerate() {
            cancel.check_step(index)?;
            if let Some(place) = places.get_mut(digit(entry.0)) {
                if let Some(to) = sorted.get_mut(*place) {
                    *to = entry;
                }
                *place += 1;
            }
        }
        core::mem::swap(&mut keys, &mut sorted);
    }
    Ok(keys)
}

/// Makes of numbers of entries the places where they begin.
pub(super) fn starts_of(counts: &mut [usize]) {
    let mut sum = 0;
    for count in counts {
        sum += core::mem::replace(count, sum);
    }
}

fn shifts(first: &[u32], second: &[u32], cancel: &Cancel) -> Result<Vec<i64>> {
    // The place of a shift is the shift plus the length of the first.
    let mut counts = vec![0_u32; first.len() + second.len() + 1];
    let origin = first.len();
    let (first, second) = (keys(first, cancel)?, keys(second, cancel)?);
    let mut rest = second.as_slice();
    for (index, group) in first.chunk_by(|a, b| a.0 == b.0).enumerate() {
        // Each one stands for up to a thousand pairs.
        if index % 256 == 0 {
            cancel.check()?;
        }
        let Some(&(key, _)) = group.first() else { continue };
        rest = rest
            .get(rest.partition_point(|other| other.0 < key)..)
            .unwrap_or_default();
        let same = rest.iter().take_while(|other| other.0 == key);
        for &(_, to) in same {
            for &(_, from) in group {
                if let Some(count) = counts.get_mut(origin + to as usize - from as usize) {
                    *count += 1;
                }
            }
        }
    }
    best_of(&counts, -(origin as i64), cancel)
}

/// The shifts that were found most often, neighbours taken together.
pub(super) fn best_shifts(mut found: LongList<i64>, cancel: &Cancel) -> Result<Vec<i64>> {
    let Some(&first) = found.first() else {
        return Ok(Vec::new());
    };
    let (mut least, mut most) = (first, first);
    for (index, &shift) in found.iter().enumerate() {
        cancel.check_step(index)?;
        (least, most) = (least.min(shift), most.max(shift));
    }
    if found.len() > MOST_SORTED {
        let mut counts = LongList::from(vec![0; most.abs_diff(least) as usize + 1]);
        for (index, shift) in found.iter().enumerate() {
            cancel.check_step(index)?;
            if let Some(count) = counts.get_mut(shift.abs_diff(least) as usize) {
                *count += 1;
            }
        }
        return best_of(&counts, least, cancel);
    }
    found.sort_unstable();
    let counted: Vec<(i64, u32)> = found
        .chunk_by(|a, b| a == b)
        .filter_map(|group| Some((*group.first()?, group.len() as u32)))
        .collect();
    let mut best = Best::default();
    for (index, &(shift, count)) in counted.iter().enumerate() {
        let near = |index: Option<usize>| {
            let (other, count) = index
                .and_then(|index| counted.get(index).copied())
                .unwrap_or((i64::MAX, 0));
            if other.abs_diff(shift) == 1 { count } else { 0 }
        };
        best.add(shift, count, near(index.checked_sub(1)) + near(index.checked_add(1)));
    }
    Ok(best.shifts())
}

/// The same for numbers of all shifts from `least` on.
fn best_of(counts: &[u32], least: i64, cancel: &Cancel) -> Result<Vec<i64>> {
    let mut best = Best::default();
    for (index, &count) in counts.iter().enumerate() {
        cancel.check_step(index)?;
        if count > 0 {
            let near = |index: Option<usize>| index.and_then(|index| counts.get(index).copied()).unwrap_or(0);
            let around = near(index.checked_sub(1)) + near(index.checked_add(1));
            best.add(least + index as i64, count, around);
        }
    }
    Ok(best.shifts())
}

/// The few shifts with the most votes, the best first.
#[derive(Default)]
struct Best(Vec<(u32, u32, i64)>);

impl Best {
    fn add(&mut self, shift: i64, count: u32, around: u32) {
        let vote = (count + around, count, shift);
        if vote.0 < MIN_VOTES || self.0.len() == MAX_SHIFTS && self.0.last().is_some_and(|last| *last > vote) {
            return;
        }
        let place = self.0.partition_point(|other| *other > vote);
        self.0.insert(place, vote);
        self.0.truncate(MAX_SHIFTS);
    }

    fn shifts(self) -> Vec<i64> {
        self.0.into_iter().map(|(.., shift)| shift).collect()
    }
}

/// Parts where the words of both differ little. Silence is no evidence: it does not count for the length and the difference, and no part begins or ends with it.
fn parts_at(first: &[u32], second: &[u32], shift: i64, options: &CompareOptions) -> Result<Vec<Part>> {
    let cancel = &options.control.cancel;
    let start = |shift: i64| usize::try_from(shift).unwrap_or(0);
    let (from, to) = (start(-shift), start(shift));
    let pairs = first
        .get(from..)
        .unwrap_or_default()
        .iter()
        .zip(second.get(to..).unwrap_or_default());
    let mut sums = vec![Sum::default()];
    let mut sum = Sum::default();
    for (index, (&a, &b)) in pairs.enumerate() {
        cancel.check_step(index)?;
        sum.bits += (a ^ b).count_ones();
        sum.audible += u32::from(a != SILENT_WORD || b != SILENT_WORD);
        sums.push(sum);
    }
    let len = sums.len() - 1;
    let at = |index: usize| sums.get(index).copied().unwrap_or(sum);
    let audible = |range: &Range<usize>| at(range.end).audible - at(range.start).audible;
    let mean =
        |range: &Range<usize>, words: usize| (at(range.end).bits - at(range.start).bits) as f32 / words.max(1) as f32;
    let least = options.min_words().min(first.len().min(second.len()) / 2).max(1);
    let mut parts = Vec::new();
    let mut open = None;
    for index in 0..=len {
        cancel.check_step(index)?;
        let around = index.saturating_sub(SMOOTHING)..(index + SMOOTHING + 1).min(len);
        let is_same = index < len && mean(&around, around.len()) <= options.max_difference;
        match (is_same, open) {
            (true, None) => open = Some(index),
            (false, Some(begin)) => {
                open = None;
                let words = audible(&(begin..index)) as usize;
                if words >= least {
                    let begin = sums.partition_point(|sum| sum.audible <= at(begin).audible) - 1;
                    let end = sums.partition_point(|sum| sum.audible < at(index).audible);
                    parts.push(Part {
                        first: from + begin,
                        second: to + begin,
                        len: end - begin,
                        errors: mean(&(begin..end), words),
                    });
                }
            }
            _ => {}
        }
    }
    Ok(parts)
}

/// Of all pairs of words up to a place.
#[derive(Debug, Clone, Copy, Default)]
struct Sum {
    bits: u32,
    /// Pairs that are not silent in both.
    audible: u32,
}
