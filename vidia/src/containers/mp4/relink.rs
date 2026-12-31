//! Finding out by how much the offsets of an index are wrong, for files that lost or gained bytes in front of or
//! between the media data.

use std::ops::Range;

use memchr::{memchr, memchr3};

use super::{Mp4Demuxer, Sample, lengths::Frames};
use crate::{
    codecs::{is_access_unit, samples::first_bytes},
    containers::Demuxer,
    media::Track,
};

/// Bytes around the expected place that are searched.
const MAX_DISTANCE: usize = 256 << 20;
/// A damaged sample looks like a misplaced one and costs a search as well.
const MAX_SEARCHES: usize = 12;
/// Samples in a row that have to fit at a new place.
const WITNESSES: usize = 4;

/// An offset behind the end of every file, with room for a sample behind it.
const OUTSIDE: u64 = u64::MAX >> 1;

/// By how much the samples from one offset of the index on are misplaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Shift {
    from: u64,
    distance: i64,
}

pub(super) fn relocated(shifts: &[Shift], offset: u64) -> u64 {
    let known = shifts.partition_point(|shift| shift.from <= offset);
    let distance = known
        .checked_sub(1)
        .and_then(|last| shifts.get(last))
        .map_or(0, |shift| shift.distance);
    // what lay in front of the file as it is now is behind its end, where nothing can be read
    offset.checked_add_signed(distance).unwrap_or(OUTSIDE)
}

/// Whether the data at this place looks like a sample of the track.
pub(super) fn has_form(data: &[u8], track: &Track, place: &Range<u64>) -> bool {
    let Some(video) = track.video() else { return false };
    let range = usize::try_from(place.start).ok().zip(usize::try_from(place.end).ok());
    let data = range.and_then(|(start, end)| data.get(start..end));
    data.is_some_and(|data| is_access_unit(video.codec, &track.codec_config, data))
}

/// Tells of places whether a sample of the track lies there, `None` for codecs whose samples have no form.
pub(super) fn form_of<'a>(data: &'a [u8], track: &'a Track) -> Option<Box<dyn FnMut(Range<u64>) -> bool + 'a>> {
    if track.video().is_some_and(|video| !first_bytes(video.codec).is_empty()) {
        return Some(Box::new(|place| has_form(data, track, &place)));
    }
    let mut frames = Frames::new(data, track)?;
    Some(Box::new(move |place| frames.is_frame(place)))
}

impl Mp4Demuxer<'_> {
    /// Compares the index with the data and corrects the offsets. Returns whether anything had to be corrected.
    pub(super) fn find_shifts(&mut self) -> bool {
        let video = self.tracks.iter().position(|track| {
            let codec = track.info.video().map(|video| video.codec);
            codec.is_some_and(|codec| !first_bytes(codec).is_empty()) && track.table.is_some()
        });
        let Some((video, codec, info)) = video.and_then(|index| {
            let info = &self.tracks.get(index)?.info;
            Some((index, info.video()?.codec, info.clone()))
        }) else {
            return false;
        };
        self.shifts.clear();
        self.mended.clear();
        self.rewind();
        let mut samples = Vec::new();
        while let Some((index, sample)) = self.next_sample() {
            if index == video && sample.size > 0 {
                samples.push(sample);
            }
        }
        self.rewind();
        let follows = |pair: &[Sample]| matches!(pair, [a, b] if a.offset.saturating_add(a.size) <= b.offset);
        // the table itself is damaged, which no shift can correct
        if !samples.windows(2).all(follows) {
            return false;
        }
        let fits = |sample: &Sample, distance: i64| {
            let start = sample.offset.saturating_add_signed(distance);
            has_form(self.data, &info, &(start..start.saturating_add(sample.size)))
        };
        let mut shifts: Vec<Shift> = Vec::new();
        let mut distance = 0;
        let mut searches = 0;
        // mostly the order of the samples in the file is the same, whatever happened to it; the one in front may have lost bytes
        let mut last: Option<(usize, u64)> = None;
        // where samples are lost, those looked for lie further and further behind them
        let (mut next_search, mut step) = (0, 1);
        for (place, sample) in samples.iter().enumerate() {
            if fits(sample, distance) {
                last = Some((place, sample.offset.saturating_add_signed(distance)));
                step = 1;
                continue;
            }
            if searches == MAX_SEARCHES {
                break;
            }
            if place < next_search {
                continue;
            }
            searches += 1;
            next_search = place + step;
            step *= 2;
            let witnesses = samples.get(place..).unwrap_or_default();
            let witnesses = witnesses.get(..WITNESSES).unwrap_or(witnesses);
            let all_fit = |distance: i64| witnesses.len() > 1 && witnesses.iter().all(|sample| fits(sample, distance));
            let is_behind =
                |distance: i64| last.is_none_or(|(_, last)| sample.offset.saturating_add_signed(distance) > last);
            let look = |fits: &dyn Fn(i64) -> bool| self.search(sample, first_bytes(codec), distance, fits);
            let found = look(&|distance| is_behind(distance) && all_fit(distance));
            // parts of the file may have changed places, and what lies between them is where the index says; where the order
            // tells nothing, a few samples may resemble others by chance
            let is_certain = witnesses.len() == WITNESSES;
            let found = found
                .or_else(|| (is_certain && all_fit(0)).then_some(0))
                .or_else(|| is_certain.then(|| look(&all_fit)).flatten());
            let Some(found) = found else {
                continue;
            };
            distance = found;
            let skipped = last.map_or(0, |(place, _)| place + 1);
            let moved = samples.get(skipped..place).unwrap_or_default();
            let moved = moved.iter().rev().take_while(|sample| fits(sample, distance)).count();
            last = Some((place, sample.offset.saturating_add_signed(distance)));
            step = 1;
            // what comes before the first sample that moved belongs to the same chunk as often as not
            let before = (place - moved).checked_sub(1).and_then(|before| samples.get(before));
            let is_inside = |before: &&Sample| before.offset.checked_add_signed(distance).is_some();
            shifts.push(Shift {
                from: before.filter(is_inside).map_or(0, |before| before.offset + before.size),
                distance,
            });
        }
        self.shifts = shifts;
        self.rewind();
        !self.shifts.is_empty()
    }

    /// Nearest distance at which a sample, which begins with one of the `first` bytes, and those after it fit.
    fn search(&self, sample: &Sample, first: &[u8], known: i64, fits: impl Fn(i64) -> bool) -> Option<i64> {
        let next = |data: &[u8]| match *first {
            [byte] => memchr(byte, data),
            [a, b, c] => memchr3(a, b, c, data),
            _ => None,
        };
        let expected = usize::try_from(sample.offset.saturating_add_signed(known))
            .ok()?
            .min(self.data.len());
        let begin = expected.saturating_sub(MAX_DISTANCE);
        let end = expected.saturating_add(MAX_DISTANCE).min(self.data.len());
        let window = self.data.get(begin..end)?;
        let mut best: Option<i64> = None;
        let mut position = 0;
        while let Some(found) = next(window.get(position..)?) {
            let start = begin + position + found;
            position += found + 1;
            let distance = i64::try_from(start).ok()? - i64::try_from(sample.offset).ok()?;
            let is_nearer = |best: i64| distance.abs_diff(known) < best.abs_diff(known);
            if best.is_none_or(is_nearer) {
                if fits(distance) {
                    best = Some(distance);
                }
            } else if start > expected {
                break;
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_move_by_the_shift_of_their_part() {
        let shifts = [Shift { from: 0, distance: -5 }, Shift { from: 100, distance: 7 }];
        assert_eq!(relocated(&shifts, 50), 45);
        assert_eq!(relocated(&shifts, 100), 107);
        assert_eq!(relocated(&[], 3), 3);
        assert_eq!(relocated(&shifts, 4), OUTSIDE);
    }
}
