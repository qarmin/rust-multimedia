//! When the pictures of H.264 and HEVC are shown whose offsets of composition are lost: their slices tell the order.

use std::collections::BTreeMap;
#[cfg(feature = "repair")]
use std::ops::Range;

use super::{Mp4Demuxer, NOTHING_NEW, Sample, movie::Mp4Track, tree::differs_in_a_byte};
use crate::{
    codecs::{Order, Place},
    containers::Demuxer,
    error::{Error, Result},
    media::VideoCodec,
};

/// By track and number of the sample, both counted from zero.
pub(super) type Compositions = BTreeMap<(usize, usize), i32>;

impl Mp4Demuxer<'_> {
    /// Returns whether any time was found again. The places of the samples have to be right before.
    #[cfg(feature = "repair")]
    pub(super) fn find_lost_order(&mut self) -> Result<bool> {
        self.compositions.clear();
        let mut found = Compositions::new();
        for index in 0..self.tracks.len() {
            let table = self.tracks.get(index).and_then(|track| track.table.as_ref());
            let lost = table.and_then(|table| table.composition.as_ref()?.filled());
            if let Some(lost) = lost
                && let Some(compositions) = self.order_of(index, &lost)?
            {
                found.extend(compositions.map(|(number, composition)| ((index, number), composition)));
            }
        }
        self.compositions = found;
        self.rewind();
        Ok(!self.compositions.is_empty())
    }

    /// Finds tables of composition in which one run is wrong, so that pictures would be shown at the time of others or far away. Returns
    /// whether there was any; the order of the slices has to explain all others.
    pub(super) fn find_wrong_order(&mut self) -> Result<bool> {
        let mut found = Compositions::new();
        for index in 0..self.tracks.len() {
            let has_runs = self.runs.get(index).is_some_and(|runs| runs.samples > 0);
            if has_runs || !self.tracks.get(index).is_some_and(has_doubtful_order) {
                continue;
            }
            let Some((places, times, hidden)) = self.places_of(index)? else {
                continue;
            };
            let table = self.tracks.get(index).and_then(|track| track.table.as_ref());
            let Some(runs) = table.and_then(|table| table.composition.as_ref()) else {
                continue;
            };
            let runs: Vec<_> = runs
                .iter()
                .map(|(count, offset)| (count, offset.cast_signed()))
                .collect();
            if let Some(right) = corrected(&places, &times, &runs, hidden) {
                if let Some(track) = self.tracks.get_mut(index) {
                    let early = right.iter().map(|&composition| -i64::from(composition)).max();
                    track.lead = early.unwrap_or(0).max(0);
                }
                let numbered = right.into_iter().enumerate();
                found.extend(numbered.map(|(number, composition)| ((index, number), composition)));
            }
        }
        self.rewind();
        let is_wrong = !found.is_empty();
        self.compositions.extend(found);
        Ok(is_wrong)
    }

    /// Places of all pictures of a track in the order of showing, their times of decoding and how much the edits hide at the start.
    fn places_of(&mut self, index: usize) -> Result<Option<(Vec<Place>, Vec<i64>, i64)>> {
        self.rewind();
        let mut samples: Vec<Sample> = Vec::new();
        while let Some((track, sample)) = self.next_sample() {
            self.cancel.check()?;
            if track == index {
                samples.push(sample);
            }
        }
        let Some(track) = self.tracks.get(index) else {
            return Ok(None);
        };
        let mut order = Order::new(&track.info);
        let mut places = Vec::with_capacity(samples.len());
        for sample in &samples {
            self.cancel.check()?;
            let place = match self.packet(track, *sample, NOTHING_NEW) {
                Ok(packet) => order.place(&packet),
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(_) => None,
            };
            let Some(place) = place else { return Ok(None) };
            places.push(place);
        }
        let times = samples.iter().map(|sample| sample.dts).collect();
        Ok(Some((places, times, track.shifts.at(0).saturating_neg())))
    }

    /// Offsets of the lost samples, unless a slice cannot be read or those that are known tell another order.
    #[cfg(feature = "repair")]
    fn order_of(
        &mut self,
        index: usize,
        lost: &Range<usize>,
    ) -> Result<Option<impl Iterator<Item = (usize, i32)> + use<>>> {
        let Some((places, times, hidden)) = self.places_of(index)? else {
            return Ok(None);
        };
        let table = self.tracks.get(index).and_then(|track| track.table.as_ref());
        let Some(runs) = table.and_then(|table| table.composition.as_ref()) else {
            return Ok(None);
        };
        let each = runs
            .iter()
            .flat_map(|(count, offset)| std::iter::repeat_n(offset.cast_signed(), count as usize));
        let mut known: Vec<_> = each.take(places.len()).collect();
        known.resize(places.len(), 0);
        let found = compositions(&places, &times, &known, lost, hidden);
        let lost = lost.clone();
        Ok(found.map(|found| lost.clone().zip(found.into_iter().skip(lost.start))))
    }
}

/// Whether two pictures would be shown at the same time, one far away from the others, or there are times for more or fewer pictures.
fn has_doubtful_order(track: &Mp4Track<'_>) -> bool {
    /// More than ten hours; the times of all of them have to fit into memory.
    const MOST_SAMPLES: u32 = 4_000_000;
    const MOST_LEFT_OUT: i64 = 64;
    let codec = track.info.video().map(|video| video.codec);
    let table = track.table.as_ref().filter(|table| table.sizes.count() <= MOST_SAMPLES);
    let Some((table, runs)) = table.and_then(|table| Some((table, table.composition.as_ref()?))) else {
        return false;
    };
    if !matches!(codec, Some(VideoCodec::H264 | VideoCodec::Hevc)) || runs.filled_any() {
        return false;
    }
    let samples = table.sizes.count() as usize;
    let each = |(count, value)| std::iter::repeat_n(value, count as usize);
    let steps = table.time_to_sample.iter().flat_map(each).take(samples);
    let mut decoded = 0_i64;
    let times: Vec<_> = steps
        .map(|step| {
            let time = decoded;
            decoded += i64::from(step);
            time
        })
        .collect();
    let mut shown: Vec<_> = runs
        .iter()
        .flat_map(each)
        .zip(&times)
        .map(|(offset, time)| time + i64::from(offset.cast_signed()))
        .collect();
    let told: u64 = runs.iter().map(|(count, _)| u64::from(count)).sum();
    shown.sort_unstable();
    // pictures left out leave a gap, and only a wrong time can be as far away as the whole track is long, or many pictures in a short one
    let room = decoded.max(MOST_LEFT_OUT * decoded / (samples as i64).max(1));
    let is_far = shown
        .last()
        .zip(shown.first())
        .is_some_and(|(last, first)| last - first > decoded + room.max(1));
    let has_twins = shown.array_windows().any(|[before, after]| before == after);
    told != samples as u64 || has_twins || is_far
}

/// Offsets from decoding to showing when pictures take the times of decoding in the order in which they are shown, all without a delay.
fn offsets_in_order(places: &[Place], times: &[i64]) -> Option<Vec<i64>> {
    let mut shown: Vec<_> = (0..places.len()).collect();
    shown.sort_by_key(|&number| places.get(number));
    let mut offsets = vec![0; places.len()];
    for (&number, slot) in shown.iter().zip(times) {
        *offsets.get_mut(number)? = slot - times.get(number)?;
    }
    Some(offsets)
}

/// The offsets of all pictures where the table is right but for a single run, `None` where it is right or wrong in other ways.
fn corrected(places: &[Place], times: &[i64], runs: &[(u32, i32)], hidden: i64) -> Option<Vec<i32>> {
    let offsets = offsets_in_order(places, times)?;
    let of_first = i64::from(runs.first()?.1) - offsets.first()?;
    let of_last = i64::from(runs.last()?.1) - offsets.last()?;
    [of_first, hidden, of_last].into_iter().find_map(|delay| {
        let all = offsets.iter().map(|offset| i32::try_from(offset + delay).ok());
        let right: Vec<_> = all.collect::<Option<_>>()?;
        is_wrong_in_one_run(runs, &right, times).then_some(right)
    })
}

fn is_wrong_in_one_run(runs: &[(u32, i32)], right: &[i32], times: &[i64]) -> bool {
    /// A run that lost some of its samples may only be noticed behind it.
    const REACH: usize = 4;
    let mut starts = vec![0];
    let mut fitting = 0;
    let fits = |start: usize, (count, value): (u32, i32)| {
        let end = start.checked_add(count as usize)?;
        let samples = right.get(start..end)?;
        samples.iter().all(|&sample| sample == value).then_some(end)
    };
    for &run in runs {
        let Some(end) = starts.last().and_then(|&start| fits(start, run)) else {
            break;
        };
        starts.push(end);
        fitting += 1;
    }
    let is_all = fitting == runs.len() && starts.last() == Some(&right.len());
    if is_all {
        return false;
    }
    let suspects = fitting.saturating_sub(REACH)..=fitting.min(runs.len().saturating_sub(1));
    suspects.into_iter().any(|suspect| {
        let (Some(&start), Some(&(count, value))) = (starts.get(suspect), runs.get(suspect)) else {
            return false;
        };
        let behind = runs.get(suspect + 1..).unwrap_or_default();
        let samples = behind
            .iter()
            .map(|&(count, _)| count as usize)
            .fold(0, usize::saturating_add);
        let Some(end) = right.len().checked_sub(samples).filter(|&end| end > start) else {
            return false;
        };
        let own = right.get(start..end).unwrap_or_default();
        let has_right_count = own.len() == count as usize;
        let has_right_value = own.first() == Some(&value);
        // where a film is cut two pictures may share a time as well, with values that no damage explains
        let length = times.last().map_or(0, |last| last.saturating_abs());
        let is_damage = |&right: &i32| {
            differs_in_a_byte(right.cast_unsigned(), value.cast_unsigned()) || i64::from(value).abs() > length
        };
        let is_explained = has_right_value || own.first().is_some_and(is_damage);
        let is_even = own.iter().all(|sample| own.first() == Some(sample));
        let mut place = end;
        let mut follows = |&run: &(u32, i32)| fits(place, run).inspect(|&end| place = end).is_some();
        is_even && is_explained && (has_right_count || has_right_value) && behind.iter().all(&mut follows)
    })
}

/// Pictures take the times of decoding in the order in which they are shown, all later by the same time. That follows from the samples that are
/// known, or else is what the edit list hides at the start, but at least as much as any picture needs to be decoded before it is shown.
#[cfg(feature = "repair")]
fn compositions(places: &[Place], times: &[i64], known: &[i32], lost: &Range<usize>, hidden: i64) -> Option<Vec<i32>> {
    let offsets = offsets_in_order(places, times)?;
    let is_known = |number: &usize| !lost.contains(number);
    let mut delays = (0..places.len())
        .filter(is_known)
        .filter_map(|number| Some(i64::from(*known.get(number)?) - offsets.get(number)?));
    let delay = if let Some(delay) = delays.next() {
        delays.all(|other| other == delay).then_some(delay)?
    } else {
        offsets.iter().map(|offset| -offset).max()?.max(hidden)
    };
    let all = offsets.into_iter().map(|offset| i32::try_from(offset + delay).ok());
    all.collect()
}

#[cfg(test)]
#[cfg(feature = "repair")]
mod tests {
    use super::*;

    #[test]
    fn times_follow_from_the_order_of_the_pictures() {
        // two groups of a key picture, a P picture and two B pictures between them
        let places: Vec<_> = [(1, 0), (1, 6), (1, 2), (1, 4), (2, 0), (2, 6), (2, 2), (2, 4)]
            .map(|(sequence, count)| Place { sequence, count })
            .to_vec();
        let times: Vec<_> = (0..8).map(|number| number * 10).collect();
        let right = [10, 30, 0, 0, 10, 30, 0, 0];
        let find = |known: &[i32], lost: Range<usize>, hidden| compositions(&places, &times, known, &lost, hidden);
        assert_eq!(find(&[10, 30, 9, 9, 9, 9, 0, 0], 2..6, 0).as_deref(), Some(&right[..]));
        assert_eq!(find(&[9; 8], 0..8, 0).as_deref(), Some(&right[..]));
        assert_eq!(find(&[9; 8], 0..8, 20), Some(right.map(|offset| offset + 10).to_vec()));
        // what is known does not fit
        assert_eq!(find(&[10, 20, 9, 9, 9, 9, 0, 0], 2..6, 0), None);
        let runs = [(1, 10), (1, 30), (2, 0), (1, 10), (1, 30), (2, 0)];
        let correct = |place: usize, wrong: (u32, i32)| {
            let mut runs = runs;
            runs[place] = wrong;
            corrected(&places, &times, &runs, 10)
        };
        assert_eq!(corrected(&places, &times, &runs, 10), None);
        for (place, wrong) in [
            (0, (1, 266)),
            (0, (0, 10)),
            (1, (1, 7000)),
            (2, (1, 0)),
            (3, (3, 10)),
            (5, (200, 0)),
            (5, (2, 10)),
        ] {
            assert_eq!(correct(place, wrong).as_deref(), Some(&right[..]), "{place} {wrong:?}");
        }
        // too much is wrong
        assert_eq!(correct(1, (4, 10)), None);
    }
}
