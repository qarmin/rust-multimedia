//! Times of packets that waver around the length that they all have.

use alloc::vec;

use super::{Run, SampleTable};
use crate::{control::Cancel, error::Result};

impl SampleTable {
    /// Gives every sample `duration` when the told ones only waver around it, and moves `times` along. Otherwise nothing changes, because sound is missing somewhere or the duration is another one.
    pub(in super::super) fn make_steady(
        &mut self,
        duration: u32,
        times: [Option<&mut i64>; 2],
        cancel: &Cancel,
    ) -> Result<()> {
        const LEAST_WAVERING: usize = 3;
        /// Programs that copy packets from a stream write how far apart they came.
        const PART: u32 = 10;
        /// Of frames, by which a packet may come late before that is a gap.
        const MOST_LATE: i64 = 2;
        /// One of so many packets may tell nearly no length, as Facebook writes them; players play them whole.
        const MOST_SHORT: u64 = 20;
        let time_of = |sample: u64| i64::try_from(sample.saturating_mul(duration.into())).unwrap_or(i64::MAX);
        let last_sample = self.samples.saturating_sub(1);
        let is_steady = |run: &Run| run.duration == duration || run.first == last_sample;
        let is_other = self.runs.len() < LEAST_WAVERING && self.runs.iter().all(|run| run.duration != duration);
        if duration == 0 || is_other || self.runs.iter().all(is_steady) {
            return Ok(());
        }
        let mut too_short = 0;
        for (index, run) in self.runs.iter().enumerate() {
            cancel.check_step(index)?;
            let is_padded = run.first == last_sample && run.duration < duration;
            let is_even = run.duration.abs_diff(duration) <= duration / PART || is_padded;
            if !is_even && run.duration < duration {
                let next = self.runs.get(index + 1).map_or(self.samples, |next| next.first);
                too_short += next - run.first;
            }
            let is_near = is_even
                || run.duration < duration && too_short <= self.samples / MOST_SHORT
                || self.makes_up(index, duration, duration / PART);
            if !is_near || run.time.saturating_sub(time_of(run.first)) > MOST_LATE * i64::from(duration) {
                return Ok(());
            }
        }
        for time in times.into_iter().flatten().filter(|time| **time > 0) {
            let sample = self.sample_at(*time);
            let cursor = self.at(sample);
            let run = self.runs.get(cursor.run);
            let old = run.map_or(0, |run| {
                let ticks = (sample - run.first).saturating_mul(run.duration.into());
                run.time.saturating_add_unsigned(ticks)
            });
            *time = time_of(sample).saturating_add(*time - old);
        }
        let padded = self.runs.last().filter(|run| run.first == last_sample);
        let padded = padded
            .map(|run| run.duration)
            .filter(|&last| last < duration - duration / PART);
        let last = padded.unwrap_or(duration);
        self.runs = vec![Run {
            first: 0,
            time: 0,
            duration,
        }];
        if last < duration && self.samples > 0 {
            self.runs.push(Run {
                first: last_sample,
                time: time_of(last_sample),
                duration: last,
            });
        }
        self.end = time_of(last_sample).saturating_add(last.into());
        Ok(())
    }

    /// Whether a run of longer steps only leads back to where samples of `duration` would be, because the ones before it were shorter. Some programs tell times in groups, such as 960 for each of six packets and then 1408.
    fn makes_up(&self, index: usize, duration: u32, tolerance: u32) -> bool {
        let Some(run) = self.runs.get(index) else {
            return false;
        };
        let (next, end) = self
            .runs
            .get(index + 1)
            .map_or((self.samples, self.end), |next| (next.first, next.time));
        let usual_end = next.saturating_mul(duration.into()).saturating_add(tolerance.into());
        // A lost packet would leave a gap of a whole one.
        let longer = duration.saturating_add(1)..=duration.saturating_add(duration / 2);
        longer.contains(&run.duration) && u64::try_from(end).is_ok_and(|end| end <= usual_end)
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::{super::Sizes, *};
    use crate::{bytes::ByteReader, media::Endian};

    const FRAME: u32 = 1024;

    fn table(durations: &[u32]) -> SampleTable {
        let mut table = SampleTable::default();
        let samples = durations.iter().map(|&duration| (duration, 1));
        table.add_fragment((0, 0), samples, &Cancel::default()).unwrap();
        table
    }

    fn times(table: &SampleTable) -> Vec<(i64, u64)> {
        let mut cursor = table.at(0);
        core::iter::from_fn(|| table.next(&mut cursor, 1))
            .map(|piece| (piece.time, piece.duration))
            .collect()
    }

    #[test]
    fn wrong_numbers_of_samples_do_not_mix_with_fragments() {
        const COUNT: u32 = 5;
        let read_times = |table: &mut SampleTable| {
            let entries = [0, 2, 3, FRAME, COUNT - 3, 1].map(u32::to_be_bytes).concat();
            let mut reader = ByteReader::new(&entries, 0, Endian::Big, "times");
            table.read_times(&mut reader, &Cancel::default()).unwrap();
        };
        let fragment = |table: &mut SampleTable| {
            let samples = [(FRAME, 1), (FRAME, 2)].into_iter();
            table.add_fragment((0, 0), samples, &Cancel::default()).unwrap();
        };
        let mut without_chunks = SampleTable {
            sizes: Sizes::Fixed(7),
            samples: COUNT.into(),
            ..SampleTable::default()
        };
        read_times(&mut without_chunks);
        without_chunks.list_sizes();
        fragment(&mut without_chunks);
        assert_eq!(times(&without_chunks), [(0, 1024), (1024, 1024)]);
        assert_eq!(without_chunks.sample_at(i64::MIN), 0);

        let mut cut_off = table(&[FRAME; 2]);
        cut_off.sizes = Sizes::Each(vec![1; COUNT as usize]);
        cut_off.runs.clear();
        cut_off.end = 0;
        read_times(&mut cut_off);
        cut_off.list_sizes();
        fragment(&mut cut_off);
        assert_eq!(times(&cut_off), [0, 1, 2, 3].map(|index| (index * 1024, 1024)));
        assert_eq!(cut_off.bytes(), 1 + 1 + 1 + 2);

        let mut short_times = table(&[FRAME; 3]);
        short_times.end = FRAME.into();
        short_times.list_sizes();
        fragment(&mut short_times);
        assert_eq!(times(&short_times), [0, 1, 2, 3, 4].map(|index| (index * 1024, 1024)));

        let mut without_times = table(&[FRAME; 2]);
        without_times.runs.clear();
        without_times.end = 0;
        without_times.list_sizes();
        fragment(&mut without_times);
        assert_eq!(times(&without_times), [(0, 0), (0, 0), (0, 1024), (1024, 1024)]);
    }

    #[test]
    fn times_that_waver_become_steady() {
        let mut wavering = table(&[1000, 1040, 1024, 990, 1100, 1024]);
        let (mut start, mut end) = (1050, wavering.end());
        wavering
            .make_steady(FRAME, [Some(&mut start), Some(&mut end)], &Cancel::default())
            .unwrap();
        let steady: Vec<_> = (0..6).map(|index| (index * 1024, 1024)).collect();
        assert_eq!(times(&wavering), steady);
        assert_eq!((start, end, wavering.end()), (1024 + 50, 6 * 1024, 6 * 1024));
    }

    #[test]
    fn times_in_groups_become_steady() {
        let groups = [&[960; 6][..], &[1408], &[960; 7], &[1472], &[960; 3]].concat();
        let mut grouped = table(&groups);
        let mut start = 960 * 6 + 100;
        grouped
            .make_steady(FRAME, [Some(&mut start), None], &Cancel::default())
            .unwrap();
        let steady: Vec<_> = (0..groups.len() as i64).map(|index| (index * 1024, 1024)).collect();
        assert_eq!((times(&grouped), start), (steady, 1024 * 6 + 100));
    }

    #[test]
    fn a_long_step_that_makes_up_for_nothing_is_a_gap() {
        for durations in [
            [1024, 1408, 1024, 1024, 1024, 1024],
            [960, 960, 1408, 1024, 1024, 1024],
            // A packet is lost where the times were early.
            [930, 930, 930, 930, 930, 930 + 1024],
        ] {
            let mut with_gap = table(&[&durations[..], &[1024; 3]].concat());
            let before = times(&with_gap);
            with_gap.make_steady(FRAME, [None, None], &Cancel::default()).unwrap();
            assert_eq!(times(&with_gap), before);
        }
    }

    #[test]
    fn a_short_first_packet_plays_whole() {
        let mut copied = table(&[960, 1024, 1024, 1024]);
        copied.make_steady(FRAME, [None, None], &Cancel::default()).unwrap();
        assert_eq!(
            times(&copied),
            (0..4).map(|index| (index * 1024, 1024)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn few_packets_without_a_length_play_whole() {
        let mut durations = [FRAME; 60];
        durations[2..5].copy_from_slice(&[1, 1, 600]);
        let mut joined = table(&durations);
        let mut end = joined.end();
        joined
            .make_steady(FRAME, [None, Some(&mut end)], &Cancel::default())
            .unwrap();
        assert_eq!((joined.end(), end), (60 * 1024, 60 * 1024));

        let mut many = table(&durations[..30]);
        let before = times(&many);
        many.make_steady(FRAME, [None, None], &Cancel::default()).unwrap();
        assert_eq!(times(&many), before);
    }

    #[test]
    fn times_that_go_back_are_evened_out() {
        let read = || {
            let mut data = vec![0, 0, 0, 0, 0, 0, 0, 4];
            for (count, step) in [(2, 1023), (1, 2362), (1, -866), (4, 1023_i32)] {
                data.extend(u32::to_be_bytes(count));
                data.extend(step.to_be_bytes());
            }
            let mut table = table(&[]);
            let mut reader = ByteReader::new(&data, 0, Endian::Big, "the times of samples");
            table.read_times(&mut reader, &Cancel::default()).unwrap();
            table.samples = 8;
            table
        };
        for (duration, expected) in [(Some(FRAME), FRAME), (None, 954)] {
            let mut table = read();
            table.even_out(duration);
            assert_eq!(table.end(), i64::from(expected) * 8);
            assert_eq!(table.at(3).run, 0);
        }
    }

    #[test]
    fn padding_and_gaps_stay() {
        let mut padded = table(&[1024, 1000, 1048, 1024, 300]);
        padded.make_steady(FRAME, [None, None], &Cancel::default()).unwrap();
        assert_eq!(times(&padded).last(), Some(&(4 * 1024, 300)));
        let mut end = 5 * 1024;
        for durations in [[1024, 1000, 5000, 1024, 1024], [960, 961, 960, 959, 900]] {
            let mut other = table(&durations);
            let before = times(&other);
            let duration = if durations[0] == 960 { 1200 } else { FRAME };
            other
                .make_steady(duration, [None, Some(&mut end)], &Cancel::default())
                .unwrap();
            assert_eq!((times(&other), end), (before, 5 * 1024));
        }
    }
}
