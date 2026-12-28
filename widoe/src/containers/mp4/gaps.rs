//! Finding the places of samples again that have no form of their own, like most sound, when the index is wrong about them: the data between
//! the samples of the other tracks is theirs, and their sizes have to fill it without a rest.

use std::{collections::HashMap, ops::Range};

use super::{
    Mp4Demuxer,
    boxes::{Boxes, kind},
};

impl Mp4Demuxer<'_> {
    /// What the samples of other tracks leave free of the media data.
    pub(super) fn free_data<'s>(&self, taken: impl Iterator<Item = &'s Range<u64>>) -> Vec<Range<u64>> {
        let media = Boxes::new(self.data, 0)
            .map_while(Result::ok)
            .filter(|found| found.kind == kind::MDAT)
            .map(|found| found.payload_offset..found.payload_offset + found.payload.len() as u64);
        without(media, taken.filter(|place| !place.is_empty()).cloned().collect())
    }
}

/// The rest of `whole`, whose ranges follow each other.
fn without(whole: impl Iterator<Item = Range<u64>>, mut taken: Vec<Range<u64>>) -> Vec<Range<u64>> {
    taken.sort_unstable_by_key(|place| place.start);
    let mut free = Vec::new();
    for range in whole {
        let mut start = range.start;
        let first = taken.partition_point(|place| place.start < range.start);
        // a sample in front that reaches into the range is as wrong as one that reaches out of it
        for place in taken.iter().skip(first).take_while(|place| place.start < range.end) {
            if place.start > start {
                free.push(start..place.start);
            }
            start = start.max(place.end);
        }
        if start < range.end {
            free.push(start..range.end);
        }
    }
    free
}

/// New places of samples, by their numbers. Those that fill free ranges where they are listed stay; the others go into the ranges between, in
/// their order.
pub(super) fn fill(listed: &[Range<u64>], free: &[Range<u64>]) -> Vec<(usize, Range<u64>)> {
    let sizes: Vec<_> = listed
        .iter()
        .map(|place| place.end.saturating_sub(place.start))
        .collect();
    let mut all = Vec::new();
    fill_part(&sizes, 0..listed.len(), free, 0..free.len(), &mut all);
    if all.len() == listed.len() {
        all.retain(|(number, place)| listed.get(*number) != Some(place));
        return all;
    }
    // sizes that repeat may fill a range with the wrong samples, so this is only for tables that do not fit as a whole
    let mut starting = HashMap::new();
    for (number, place) in listed.iter().enumerate() {
        starting.entry(place.start).or_insert(number);
    }
    let mut found = Vec::new();
    let (mut sample, mut range) = (0, 0);
    let mut close = |samples: Range<usize>, ranges: Range<usize>| {
        if !samples.is_empty() && !ranges.is_empty() {
            fill_part(&sizes, samples, free, ranges, &mut found);
        }
    };
    for (number, place) in free.iter().enumerate() {
        let Some(&first) = starting.get(&place.start).filter(|&&first| first >= sample) else {
            continue;
        };
        let behind = listed.get(first..).unwrap_or_default();
        let Some(count) = count_filling(place, behind) else {
            continue;
        };
        close(sample..first, range..number);
        (sample, range) = (first + count, number + 1);
    }
    close(sample..listed.len(), range..free.len());
    found
}

/// How many of the samples, which have to follow each other, fill the range.
fn count_filling(range: &Range<u64>, samples: &[Range<u64>]) -> Option<usize> {
    let mut end = range.start;
    for (number, sample) in samples.iter().enumerate() {
        if sample.start != end || sample.end > range.end {
            return None;
        }
        end = sample.end;
        if end == range.end {
            return Some(number + 1);
        }
    }
    None
}

/// From the front as far as samples fill ranges without a rest, then from the back.
fn fill_part(
    sizes: &[u64],
    mut samples: Range<usize>,
    free: &[Range<u64>],
    mut ranges: Range<usize>,
    found: &mut Vec<(usize, Range<u64>)>,
) {
    while let Some(range) = free.get(ranges.start).filter(|_| !ranges.is_empty()) {
        let left = sizes.get(samples.clone()).unwrap_or_default();
        let Some(count) = count_with_sum(left.iter(), range.end - range.start) else {
            break;
        };
        let mut start = range.start;
        for (number, size) in samples.clone().zip(left).take(count) {
            found.push((number, start..start + size));
            start += size;
        }
        samples.start += count;
        ranges.start += 1;
    }
    while let Some(range) = ranges.end.checked_sub(1).and_then(|last| free.get(last)) {
        let left = sizes.get(samples.clone()).unwrap_or_default();
        let Some(count) = count_with_sum(left.iter().rev(), range.end - range.start).filter(|_| !ranges.is_empty())
        else {
            break;
        };
        let mut end = range.end;
        for (number, size) in samples.clone().zip(left).rev().take(count) {
            found.push((number, end - size..end));
            end -= size;
        }
        samples.end -= count;
        ranges.end -= 1;
    }
}

/// How many of the sizes make up the sum; one of zero is what damage leaves behind.
fn count_with_sum<'s>(sizes: impl Iterator<Item = &'s u64>, sum: u64) -> Option<usize> {
    let mut left = sum;
    for (number, &size) in sizes.enumerate() {
        left = left.checked_sub(size).filter(|_| size > 0)?;
        if left == 0 {
            return Some(number + 1);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOST: u64 = u64::MAX / 2;

    fn places(places: &[(u64, u64)]) -> Vec<Range<u64>> {
        places.iter().map(|&(start, size)| start..start + size).collect()
    }

    #[test]
    fn free_is_what_no_other_sample_has() {
        let media = [100..200, 300..400];
        let taken = places(&[(350, 50), (120, 10), (130, 20), (100, 5), (LOST, 7)]);
        assert_eq!(without(media.into_iter(), taken), [105..120, 150..200, 300..350]);
    }

    #[test]
    fn samples_fill_the_ranges_around_those_that_are_right() {
        let free = places(&[(0, 30), (100, 25), (200, 40), (300, 12), (400, 9)]);
        let right = [
            (0, 10),
            (10, 20),
            (100, 25),
            (200, 15),
            (215, 25),
            (300, 12),
            (400, 4),
            (404, 5),
        ];
        assert_eq!(fill(&places(&right), &free), []);
        let mut wrong = right;
        for sample in [2, 3, 4, 5] {
            wrong[sample].0 = LOST;
        }
        let mended: Vec<_> = (2..6).zip(places(&right[2..6])).collect();
        assert_eq!(fill(&places(&wrong), &free), mended);
    }

    #[test]
    fn sizes_that_repeat_do_not_deceive() {
        let free = places(&[(0, 10), (100, 20), (200, 10), (300, 20)]);
        // the first sample was counted twice, so every chunk has the samples of the next one
        let wrong = [(0, 10), (10, 10), (100, 10), (110, 10), (200, 10), (300, 10)];
        let right = places(&[(0, 10), (100, 10), (110, 10), (200, 10), (300, 10), (310, 10)]);
        let expected: Vec<_> = (0..).zip(right).filter(|(number, _)| *number > 0).collect();
        let mut found = fill(&places(&wrong), &free);
        found.sort_unstable_by_key(|(number, _)| *number);
        assert_eq!(found, expected);
    }

    #[test]
    fn a_lost_size_costs_only_its_range() {
        let free = places(&[(0, 30), (100, 25), (200, 40)]);
        let wrong = [(LOST, 10), (LOST, 20), (LOST, 0), (LOST, 15), (LOST, 25)];
        let mut found = fill(&places(&wrong), &free);
        found.sort_unstable_by_key(|(number, _)| *number);
        assert_eq!(found, [(0, 0..10), (1, 10..30), (3, 200..215), (4, 215..240)]);
    }

    #[test]
    fn nothing_is_filled_with_a_rest() {
        let free = places(&[(0, 31), (100, 26)]);
        assert_eq!(fill(&places(&[(LOST, 10), (LOST, 20), (LOST, 25)]), &free), []);
    }
}
