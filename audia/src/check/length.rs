//! Whether the header tells how long the file is. Players take the length from there, and without it their seek bar is of no use.

use alloc::format;
use core::time::Duration;

use crate::{
    containers::StatedLength,
    error::{Error, ErrorKind},
    media::{Packet, Track},
    problem::{Problem, ProblemKind},
};

/// The header may be wrong by this part: some programs count only one of the tracks.
const TOLERATED_PART: u32 = 10;
/// Files of a few packets are not judged by the part alone.
const TOLERATED_TIME: Duration = Duration::from_secs(1);

/// When the packets begin.
#[derive(Debug, Default)]
pub(super) struct Span(Option<(Duration, Duration)>);

impl Span {
    pub(super) fn add(&mut self, packet: &Packet<'_>, tracks: &[Track]) {
        let track = tracks.iter().find(|track| track.id == packet.track);
        if let Some((track, time)) = track.zip(packet.time) {
            self.add_time(track.time_base.to_time(time, track.sample_rate));
        }
    }

    fn add_time(&mut self, time: Duration) {
        let (first, last) = self.0.unwrap_or((time, time));
        self.0 = Some((first.min(time), last.max(time)));
    }

    /// With `is_cut` the file is known to have lost its end, so that a length beyond it says nothing new.
    pub(super) fn compare(&self, stated: StatedLength, is_cut: bool) -> Option<Problem> {
        const CONSEQUENCE: &str = "players show a wrong length and cannot seek";
        let (first, last) = self.0.filter(|(first, last)| first < last)?;
        let span = last.saturating_sub(first);
        let is_longer =
            |long: Duration, short: Duration| long.saturating_sub(short) > TOLERATED_TIME.max(long / TOLERATED_PART);
        let message = match stated {
            StatedLength::Missing => return Some(Problem::unfinished()),
            StatedLength::Told(told) | StatedLength::Expected { told, .. } if is_longer(span, told) => {
                let (told, span) = (told.as_secs_f64(), span.as_secs_f64());
                format!("the file tells a length of {told:.1} s, but goes on for {span:.1} s: {CONSEQUENCE}")
            }
            StatedLength::Expected { told, reached } if !is_cut && is_longer(told, last.max(reached)) => {
                let (told, end) = (told.as_secs_f64(), last.max(reached).as_secs_f64());
                format!(
                    "the recording was never finished: the file tells a length of {told:.1} s, but ends after {end:.1} s, {CONSEQUENCE}"
                )
            }
            StatedLength::Unneeded | StatedLength::Told(_) | StatedLength::Expected { .. } => return None,
        };
        Some(Problem::new(
            ProblemKind::Length,
            &Error::new(ErrorKind::Damaged, message),
        ))
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::String;

    use super::*;

    /// Of a file whose packets begin in every second up to `last`.
    fn problem(last: u64, stated: StatedLength) -> Option<String> {
        let mut span = Span::default();
        (0..=last).for_each(|time| span.add_time(Duration::from_secs(time)));
        span.compare(stated, false).map(|problem| problem.message)
    }

    fn expected(told: u64, reached: u64) -> StatedLength {
        StatedLength::Expected {
            told: Duration::from_secs(told),
            reached: Duration::from_secs(reached),
        }
    }

    #[test]
    fn a_length_may_be_a_little_wrong() {
        let told = |seconds| StatedLength::Told(Duration::from_secs(seconds));
        for seconds in [91, 100, 1000] {
            assert_eq!(problem(100, told(seconds)), None, "{seconds}");
        }
        assert!(problem(100, told(89)).is_some());
        assert!(problem(100, expected(89, 100)).is_some());
        assert_eq!(problem(100, expected(110, 99)), None);
        assert!(problem(100, expected(112, 99)).unwrap().contains("ends after 100.0 s"));
    }

    #[test]
    fn sound_may_end_before_the_pictures() {
        assert_eq!(problem(10, expected(100, 95)), None);
    }

    #[test]
    fn a_missing_length_matters_only_to_more_than_one_packet() {
        assert!(problem(2, StatedLength::Missing).is_some());
        assert_eq!(problem(0, StatedLength::Missing), None);
        assert_eq!(problem(2, StatedLength::Unneeded), None);
    }
}
