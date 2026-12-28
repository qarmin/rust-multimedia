//! Finding the samples again whose sizes or places in the index are wrong, by the pictures that lie in the data.
//!
//! Samples that fit the data stand firm. What lies between two of them is searched for pictures, which are paired with
//! the samples that the index tells of there, so that these keep their times.

use std::{collections::BTreeMap, ops::Range};

use super::{Mp4Demuxer, gaps::fill, lengths, movie::Mp4Track, relink::has_form, tables::SampleTable};
use crate::{
    codecs::samples::first_bytes,
    containers::{
        Demuxer,
        rewrite::{FindPictures, Search},
    },
    error::Result,
};

/// By track and number of the sample, both counted from zero.
pub(super) type Mended = BTreeMap<(usize, usize), Range<u64>>;

/// Pictures looked at to find the one that belongs to a sample.
const REACH: usize = 64;

impl Mp4Demuxer<'_> {
    pub(super) fn find_misplaced(&mut self, find: &mut FindPictures<'_>) -> Result<bool> {
        self.mended.clear();
        self.keep_homeless(true);
        let mut listed = vec![Vec::new(); self.tracks.len()];
        self.rewind();
        while let Some((index, sample)) = self.next_sample() {
            self.cancel.check()?;
            if let Some(places) = listed.get_mut(index) {
                places.push(sample.offset..sample.offset.saturating_add(sample.size));
            }
        }
        let mut mended = Mended::new();
        for index in 0..listed.len() {
            self.mend_track(index, &listed, find, &mut mended)?;
        }
        for (&(index, number), place) in &mended {
            if let Some(listed) = listed.get_mut(index).and_then(|places| places.get_mut(number)) {
                listed.clone_from(place);
            }
        }
        // where data was added or lost the index is right about sizes and order, and a byte too many would seem to be a wrong place
        if self.shifts.is_empty() {
            self.mend_formless(&listed, &mut mended)?;
        }
        self.keep_homeless(!mended.is_empty());
        self.mended = mended;
        self.rewind();
        Ok(!self.mended.is_empty())
    }

    fn keep_homeless(&mut self, keeps: bool) {
        for track in &mut self.tracks {
            if let Some(table) = &mut track.table {
                table.keeps_homeless = keeps;
            }
        }
    }

    /// Sound, and pictures of codecs that cannot be recognized.
    fn mend_formless(&self, listed: &[Vec<Range<u64>>], mended: &mut Mended) -> Result<()> {
        for (index, (track, samples)) in self.tracks.iter().zip(listed).enumerate() {
            let is_packed = |table: &SampleTable<'_>| table.packing.is_some();
            if has_known_form(track) || track.table.as_ref().is_none_or(is_packed) {
                continue;
            }
            let others = (0..).zip(listed).filter(|&(other, _)| other != index);
            let free = self.free_data(others.flat_map(|(_, places)| places));
            let found = match lengths::split(self.data, &track.info, samples, &free, &self.cancel)? {
                Some(places) => {
                    let all = places.into_iter().enumerate();
                    all.filter(|(number, place)| samples.get(*number) != Some(place))
                        .collect()
                }
                None => fill(samples, &free),
            };
            mended.extend(found.into_iter().map(|(number, place)| ((index, number), place)));
        }
        Ok(())
    }

    fn mend_track<'s>(
        &self,
        index: usize,
        listed: &'s [Vec<Range<u64>>],
        find: &mut FindPictures<'_>,
        mended: &mut Mended,
    ) -> Result<()> {
        let (Some(track), Some(samples)) = (self.tracks.get(index), listed.get(index)) else {
            return Ok(());
        };
        if !has_known_form(track) {
            return Ok(());
        }
        let mut last: Option<(&Range<u64>, bool)> = None;
        let is_firm = |place: &'s Range<u64>| {
            // what follows a sample of a wrong size is misplaced as well, and tiny pictures of equal size may hide it
            let is_reached = last.is_none_or(|(before, was_firm)| was_firm || before.end != place.start);
            let is_firm = is_reached && has_form(self.data, &track.info, place);
            last = Some((place, is_firm));
            is_firm
        };
        let fits: Vec<_> = samples.iter().map(is_firm).collect();
        if !fits.contains(&false) {
            return Ok(());
        }
        let mut firm: Vec<_> = (0..)
            .zip(listed)
            .filter(|&(other, _)| other != index)
            .flat_map(|(_, places)| places.iter().map(|place| place.start))
            .collect();
        firm.extend(
            samples
                .iter()
                .zip(&fits)
                .filter_map(|(place, &fits)| fits.then_some(place.start)),
        );
        firm.sort_unstable();
        let mut first = 0;
        for run in fits.chunk_by(|a, b| a == b) {
            let numbers = first..first + run.len();
            first = numbers.end;
            if run.first() == Some(&true) {
                continue;
            }
            // the picture in front tells which ones can follow it
            let known = numbers.start.checked_sub(1).and_then(|before| samples.get(before));
            let known = known.cloned().unwrap_or(0..0);
            let end = samples
                .get(numbers.end)
                .map_or(self.data.len() as u64, |behind| behind.start);
            let lost = samples.get(numbers.clone()).unwrap_or_default();
            if known.end >= end {
                continue;
            }
            let mut found = find(&Search {
                track: &track.info,
                range: known.start..end,
                likely: [&known].into_iter().chain(lost).map(|place| place.start).collect(),
            })?;
            found.retain(|picture| picture.start >= known.end);
            let pairs = pairs(lost, &found);
            for &(number, picture) in &pairs {
                let (Some(old), Some(new)) = (lost.get(number), found.get(picture)) else {
                    continue;
                };
                let behind = lost.get(number..).unwrap_or_default();
                if !is_in_pieces(new, behind) && is_misplaced(old, new, &firm, &pairs, &found) {
                    mended.insert((index, numbers.start + number), new.clone());
                }
            }
        }
        Ok(())
    }
}

fn has_known_form(track: &Mp4Track<'_>) -> bool {
    let video = track.info.video();
    video.is_some_and(|video| !first_bytes(video.codec).is_empty())
}

/// Whether the samples are just smaller than whole pictures, like fields.
fn is_in_pieces(picture: &Range<u64>, samples: &[Range<u64>]) -> bool {
    let mut end = picture.start;
    let pieces = samples.iter().map_while(|sample| {
        let is_next = sample.start == end && sample.end <= picture.end;
        end = sample.end;
        is_next.then_some(end)
    });
    pieces.enumerate().any(|(place, end)| place > 0 && end == picture.end)
}

/// `false` when the index may be right and the picture is only what damage has left of the sample.
fn is_misplaced(
    old: &Range<u64>,
    new: &Range<u64>,
    firm: &[u64],
    pairs: &[(usize, usize)],
    found: &[Range<u64>],
) -> bool {
    if old == new || old.start > new.start || old.end < new.end {
        return old != new;
    }
    let is_inside = |start: u64| start > old.start && start < old.end;
    let next = firm.partition_point(|&start| start <= old.start);
    let start_of = |&(_, picture): &(usize, usize)| found.get(picture).map_or(u64::MAX, |other| other.start);
    let next_pair = pairs.partition_point(|pair| start_of(pair) <= new.start);
    firm.get(next).is_some_and(|&start| is_inside(start))
        || pairs.get(next_pair).is_some_and(|pair| is_inside(start_of(pair)))
}

/// Which picture belongs to which sample: as many pictures as samples between two pairs that are certain follow each other.
fn pairs(samples: &[Range<u64>], found: &[Range<u64>]) -> Vec<(usize, usize)> {
    if samples.len() == found.len() {
        return (0..samples.len()).map(|place| (place, place)).collect();
    }
    let size =
        |ranges: &[Range<u64>], place: usize| ranges.get(place).map(|range| range.end.saturating_sub(range.start));
    let mut pairs = Vec::new();
    let (mut sample, mut picture) = (0, 0);
    let mut close = |sample: usize, picture: usize, until: (usize, usize)| {
        if until.0 - sample == until.1 - picture {
            pairs.extend((sample..until.0).zip(picture..until.1));
        }
    };
    for (number, place) in samples.iter().enumerate() {
        let near = picture..found.len().min(picture + REACH);
        let has_size = |at: usize, by: usize| size(samples, number + by) == size(found, at + by);
        let same_start = near
            .clone()
            .find(|&at| found.get(at).is_some_and(|range| range.start == place.start));
        let certain = same_start.or_else(|| {
            near.clone()
                .find(|&at| has_size(at, 0) && size(found, at + 1).is_some() && has_size(at, 1))
        });
        if let Some(at) = certain {
            close(sample, picture, (number, at));
            close(number, at, (number + 1, at + 1));
            (sample, picture) = (number + 1, at + 1);
        }
    }
    close(sample, picture, (samples.len(), found.len()));
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges(places: &[(u64, u64)]) -> Vec<Range<u64>> {
        places.iter().map(|&(start, size)| start..start + size).collect()
    }

    #[test]
    fn samples_find_their_pictures_around_a_lost_one() {
        let found = ranges(&[(0, 10), (10, 20), (50, 15), (65, 25), (90, 5)]);
        // sizes that are right at wrong places, and the third picture is lost in the data
        let samples = ranges(&[(900, 10), (910, 20), (930, 30), (960, 15), (975, 25), (1000, 5)]);
        assert_eq!(pairs(&samples, &found), [(0, 0), (3, 2), (4, 3), (5, 4)]);
        // wrong sizes from the second sample of the first chunk on; the second chunk begins with the picture at 50
        let samples = ranges(&[(0, 10), (10, 0), (10, 0), (50, 0), (50, 0), (50, 0)]);
        assert_eq!(pairs(&samples, &found), [(0, 0), (1, 1), (3, 2), (4, 3), (5, 4)]);
        assert_eq!(pairs(&samples[..5], &found), [(0, 0), (1, 1), (2, 2), (3, 3), (4, 4)]);
    }

    #[test]
    fn fields_stay_apart() {
        let picture = 100..130;
        assert!(is_in_pieces(&picture, &ranges(&[(100, 10), (110, 20), (130, 5)])));
        assert!(!is_in_pieces(&picture, &ranges(&[(100, 30), (130, 5)])));
        assert!(!is_in_pieces(&picture, &ranges(&[(100, 10), (110, 25)])));
        assert!(!is_in_pieces(&picture, &ranges(&[(100, 0), (100, 0), (100, 0)])));
    }

    #[test]
    fn a_damaged_picture_does_not_blame_the_index() {
        let part = ranges(&[(100, 30)]);
        let pairs = [(0, 0)];
        assert!(!is_misplaced(&(100..200), &part[0], &[0, 200], &pairs, &part));
        assert!(is_misplaced(&(100..200), &part[0], &[0, 150, 200], &pairs, &part));
        assert!(is_misplaced(&(100..120), &part[0], &[0, 200], &pairs, &part));
        assert!(is_misplaced(&(300..400), &part[0], &[0, 200], &pairs, &part));
    }
}
