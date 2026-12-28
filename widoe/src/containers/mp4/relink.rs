//! Finding out by how much the offsets of an index are wrong, for files that lost or gained bytes in front of or
//! between the media data.

use std::ops::Range;

use memchr::{memchr, memchr3};

use super::{Mp4Demuxer, Sample};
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
    offset.saturating_add_signed(distance)
}

/// Whether the data at this place looks like a sample of the track.
pub(super) fn has_form(data: &[u8], track: &Track, place: &Range<u64>) -> bool {
    let Some(video) = track.video() else { return false };
    let range = usize::try_from(place.start).ok().zip(usize::try_from(place.end).ok());
    let data = range.and_then(|(start, end)| data.get(start..end));
    data.is_some_and(|data| is_access_unit(video.codec, &track.codec_config, data))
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
        // whatever happened to the file, the order of the samples in it is the same; the one in front may have lost bytes
        let mut last = None;
        for (place, sample) in samples.iter().enumerate() {
            if fits(sample, distance) {
                last = Some(sample.offset.saturating_add_signed(distance));
                continue;
            }
            if searches == MAX_SEARCHES {
                break;
            }
            searches += 1;
            let witnesses = samples.get(place..).unwrap_or_default();
            let witnesses = witnesses.get(..WITNESSES).unwrap_or(witnesses);
            let Some(found) = self.search(sample, first_bytes(codec), distance, |distance| {
                let is_behind = last.is_none_or(|last| sample.offset.saturating_add_signed(distance) > last);
                is_behind && witnesses.len() > 1 && witnesses.iter().all(|sample| fits(sample, distance))
            }) else {
                continue;
            };
            distance = found;
            last = Some(sample.offset.saturating_add_signed(distance));
            // what comes before the first sample that moved belongs to the same chunk as often as not
            let before = place.checked_sub(1).and_then(|before| samples.get(before));
            shifts.push(Shift {
                from: before.map_or(0, |before| before.offset + before.size),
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
    }
}
