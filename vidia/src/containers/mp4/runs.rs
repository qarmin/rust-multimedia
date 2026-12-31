//! Tables of a time for every sample, in runs of samples with the same one, and what stands for runs that are damaged.

use std::ops::Range;

use super::tables::Records;

/// Samples of sound in a frame of AAC, MPEG layers one to three, AC-3 and Opus, which is what a sample lasts for in most files.
const USUAL_SOUND_FRAMES: [u32; 8] = [384, 576, 960, 1024, 1152, 1536, 1920, 2048];
/// The header of a track leaves out the silence that fills the last frame, so an even duration misses the right one by up to this part.
const USUAL_FRAME_TOLERANCE: u32 = 100;

/// Rounds a duration to the usual one of sound if it is close to it.
fn sound_frame(ticks: u32) -> u32 {
    let usual = USUAL_SOUND_FRAMES.into_iter();
    { usual }
        .find(|usual| usual.abs_diff(ticks) <= usual / USUAL_FRAME_TOLERANCE)
        .unwrap_or(ticks)
}

/// Records of `(count, value)`.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Runs<'a> {
    records: Records<'a, 8>,
    filling: Option<Filling>,
}

/// Replaces the runs from the first damaged one to the last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Filling {
    start: usize,
    end: usize,
    /// Those that no other run has.
    samples: u32,
    value: u32,
}

impl<'a> From<Records<'a, 8>> for Runs<'a> {
    fn from(records: Records<'a, 8>) -> Self {
        Self { records, filling: None }
    }
}

impl Runs<'_> {
    pub(super) const fn len(&self) -> usize {
        self.records.len()
    }

    pub(super) fn get(&self, run: usize) -> Option<(u32, u32)> {
        match self.filling {
            Some(filling) if run == filling.start => Some((filling.samples, filling.value)),
            Some(filling) if (filling.start..filling.end).contains(&run) => Some((0, 0)),
            _ => self.stored(run),
        }
    }

    /// Numbers of the samples whose values are only likely ones.
    #[cfg(feature = "repair")]
    pub(super) fn filled(&self) -> Option<Range<usize>> {
        let filling = self.filling?;
        let before = (0..filling.start).filter_map(|run| self.stored(run));
        let first = before.fold(0, |sum: usize, (count, _)| sum.saturating_add(count as usize));
        Some(first..first.saturating_add(filling.samples as usize))
    }

    #[cfg(feature = "check")]
    pub(super) const fn filled_any(&self) -> bool {
        self.filling.is_some()
    }

    fn stored(&self, run: usize) -> Option<(u32, u32)> {
        Some((self.records.field(run, 0)?, self.records.field(run, 4)?))
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (u32, u32)> {
        (0..self.len()).filter_map(|run| self.get(run))
    }

    fn samples_outside(&self, damaged: &Range<usize>) -> u64 {
        let outside = (0..self.len()).filter(|run| !damaged.contains(run));
        outside
            .filter_map(|run| self.stored(run))
            .map(|(count, _)| u64::from(count))
            .sum()
    }

    /// The runs that cannot be, if the table does not fit the number of samples. Muxers that only count wrong leave runs of a usual length,
    /// so an empty or a far too long one has to be there as well.
    fn damaged(&self, samples: u32, is_too_much: impl Fn(u32, u32) -> bool) -> Option<Range<usize>> {
        if self.samples_outside(&(0..0)) == u64::from(samples) {
            return None;
        }
        let has_no_sense = |(count, _): (u32, u32)| count == 0 || count / 2 > samples;
        let mut stored = (0..self.len()).filter_map(|run| self.stored(run));
        if !stored.any(has_no_sense) {
            return None;
        }
        // the edge of the damage may lie between a count and its value
        let is_damaged = |&run: &usize| {
            self.stored(run)
                .is_some_and(|(count, value)| has_no_sense((count, value)) || is_too_much(count, value))
        };
        let first = (0..self.len()).find(is_damaged)?;
        let last = (0..self.len()).rev().find(is_damaged)?;
        Some(first..last + 1)
    }

    fn fill(&mut self, damaged: &Range<usize>, samples: u32, value: impl FnOnce(&Self, u32) -> u32) {
        let left = u64::from(samples).saturating_sub(self.samples_outside(damaged)) as u32;
        let filling = Filling {
            start: damaged.start,
            end: damaged.end,
            samples: 0,
            value: 0,
        };
        self.filling = Some(filling);
        self.filling = Some(Filling {
            samples: left,
            value: value(self, left),
            ..filling
        });
    }

    /// Finds damage in a table of durations and gives the samples there equal ones, so that all of them last for `ticks` as the header of
    /// the track tells, or nearly so for the frames of sound. Returns whether there was any.
    pub(super) fn mend_durations(&mut self, samples: u32, ticks: u64, is_sound: bool) -> bool {
        let is_too_long = |count: u32, delta: u32| ticks > 0 && u64::from(count) * u64::from(delta) > ticks;
        let Some(damaged) = self.damaged(samples, is_too_long) else {
            return false;
        };
        self.fill(&damaged, samples, |runs, left| {
            let known: u64 = runs
                .iter()
                .map(|(count, delta)| u64::from(count) * u64::from(delta))
                .sum();
            match ticks.checked_sub(known) {
                Some(missing) if missing > 0 => {
                    let half = u64::from(left / 2);
                    let even = ((missing + half) / u64::from(left.max(1))) as u32;
                    if is_sound { sound_frame(even) } else { even }
                }
                _ => runs
                    .iter()
                    .find(|&(count, delta)| count > 0 && delta > 0)
                    .map_or(1, |(_, delta)| delta),
            }
        });
        true
    }

    /// The same for the time from decoding a sample to showing it, where the mean of all others takes the place of what is lost.
    pub(super) fn mend_offsets(&mut self, samples: u32, ticks: u64) -> bool {
        let is_too_far = |_: u32, offset: u32| ticks > 0 && u64::from(offset.cast_signed().unsigned_abs()) > ticks;
        let Some(damaged) = self.damaged(samples, is_too_far) else {
            return false;
        };
        self.fill(&damaged, samples, |runs, _| {
            let known = runs.iter().fold((0_i128, 0_i128), |(sum, samples), (count, offset)| {
                let count = i128::from(count);
                (sum + count * i128::from(offset.cast_signed()), samples + count)
            });
            (known.0 / known.1.max(1)) as i32 as u32
        });
        true
    }
}

/// Whether numbers of samples, which have to go up, go down on the way, are nothing but zeros or lie far beyond the last sample.
pub(super) fn is_damaged_list(list: &Records<'_, 4>, samples: u32) -> bool {
    let numbers = || (0..list.len()).filter_map(|place| list.field(place, 0));
    let mut pairs = numbers().zip(numbers().skip(1));
    pairs.any(|(before, number)| number < before || number == 0) || numbers().any(|number| number / 2 > samples)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::ByteReader;

    const GARBAGE: u32 = 0xA5A5_A5A5;

    fn table(runs: &[(u32, u32)]) -> Vec<u8> {
        let words = runs.iter().flat_map(|&run| <[u32; 2]>::from(run));
        std::iter::once(runs.len() as u32)
            .chain(words)
            .flat_map(u32::to_be_bytes)
            .collect()
    }

    fn mended(runs: &[(u32, u32)], mend: impl FnOnce(&mut Runs<'_>) -> bool) -> Option<Vec<(u32, u32)>> {
        let data = table(runs);
        let mut runs = Runs::from(Records::parse(&mut ByteReader::new(&data, 0, "test")).unwrap());
        mend(&mut runs).then(|| runs.iter().filter(|&(count, _)| count > 0).collect())
    }

    #[test]
    fn durations_that_are_lost_follow_from_the_length() {
        let durations = |runs: &[(u32, u32)], ticks| mended(runs, |runs| runs.mend_durations(10, ticks, false));
        assert_eq!(durations(&[(4, 100), (6, 50)], 700), None);
        let garbage = (GARBAGE, GARBAGE);
        assert_eq!(durations(&[garbage], 1000), Some(vec![(10, 100)]));
        assert_eq!(
            durations(&[(4, 100), (1, GARBAGE), garbage, (3, 10), garbage, (2, 50)], 900),
            Some(vec![(4, 100), (4, 100), (2, 50)])
        );
        assert_eq!(durations(&[(4, 100), (0, 0)], 1000), Some(vec![(4, 100), (6, 100)]));
        assert_eq!(durations(&[(4, 100), (0, 0)], 0), Some(vec![(4, 100), (6, 100)]));
    }

    #[test]
    fn lost_durations_of_sound_are_whole_frames() {
        let garbage = [(GARBAGE, GARBAGE)];
        let sound = |ticks| mended(&garbage, |runs| runs.mend_durations(10, ticks, true));
        assert_eq!(sound(10_210), Some(vec![(10, 1024)]));
        assert_eq!(sound(7000), Some(vec![(10, 700)]));
        let pictures = mended(&garbage, |runs| runs.mend_durations(10, 10_210, false));
        assert_eq!(pictures, Some(vec![(10, 1021)]));
    }

    #[test]
    fn wrong_counts_alone_are_no_damage() {
        let durations = |runs: &[(u32, u32)]| mended(runs, |runs| runs.mend_durations(10, 1000, false));
        assert_eq!(durations(&[(9, 100)]), None);
        assert_eq!(durations(&[(15, 100)]), None);
        assert_eq!(durations(&[(10, 100), (0, 0)]), None);
    }

    #[test]
    fn offsets_that_are_lost_are_like_the_others() {
        let back = 20_u32.wrapping_neg();
        let offsets = |runs: &[(u32, u32)]| mended(runs, |runs| runs.mend_offsets(10, 1000));
        assert_eq!(offsets(&[(5, back), (5, 40)]), None);
        assert_eq!(
            offsets(&[(2, back), (GARBAGE, 1), (2, 40)]),
            Some(vec![(2, back), (6, 10), (2, 40)])
        );
    }

    #[test]
    fn lists_go_up() {
        let is_damaged = |numbers: &[u32]| {
            let words = std::iter::once(numbers.len() as u32).chain(numbers.iter().copied());
            let data: Vec<u8> = words.flat_map(u32::to_be_bytes).collect();
            is_damaged_list(&Records::parse(&mut ByteReader::new(&data, 0, "test")).unwrap(), 10)
        };
        // some muxers count from zero, or go on behind the end
        assert!(
            ![&[][..], &[1, 5, 9], &[0, 4, 8], &[1, 1, 5], &[1, 9, 12]]
                .into_iter()
                .any(is_damaged)
        );
        assert!(
            [&[1, 0, 0, 9][..], &[1, GARBAGE], &[5, 2], &[0, 0]]
                .into_iter()
                .all(is_damaged)
        );
    }
}
