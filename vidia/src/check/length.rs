//! Whether the header tells how long the file is. Players take the length from there, and without it their seek bar is of no use.

use super::{Problem, ProblemKind};
use crate::{
    containers::StatedLength,
    media::{Packet, Track, TrackKind},
};

/// The header may be wrong by this share: some programs count only one of the tracks.
const TOLERATED_SHARE: f64 = 0.1;
/// Files of a few pictures are not judged by the share alone.
const TOLERATED_SECONDS: f64 = 1.0;
/// The last picture may be shown for this many times the longest pause between two others.
const LAST_PICTURE: f64 = 2.0;

/// When the packets of pictures and sound begin, in seconds.
#[derive(Debug, Default)]
pub(super) struct Span {
    ends: Option<(f64, f64)>,
    longest_pause: f64,
}

impl Span {
    pub(super) fn add(&mut self, packet: &Packet<'_>, track: &Track) {
        if matches!(track.kind, TrackKind::Other) {
            return;
        }
        if let Some(pts) = packet.pts {
            self.add_time(track.time_base.seconds(pts));
        }
    }

    fn add_time(&mut self, time: f64) {
        let (first, last) = self.ends.unwrap_or((time, time));
        self.longest_pause = self.longest_pause.max(time - last);
        self.ends = Some((first.min(time), last.max(time)));
    }

    /// With `is_cut` the file is known to have lost its end, so that a length beyond it says nothing new.
    pub(super) fn compare(&self, stated: StatedLength, is_cut: bool) -> Option<Problem> {
        const CONSEQUENCE: &str = "players show a wrong length and cannot seek";
        let (first, last) = self.ends.filter(|(first, last)| first < last)?;
        let span = last - first;
        let tolerated = |length: f64| TOLERATED_SECONDS.max(length * TOLERATED_SHARE);
        let is_short = |told: f64| span - told > tolerated(span);
        let is_long = |told: f64| told - last.max(span) > tolerated(told).max(self.longest_pause * LAST_PICTURE);
        let message = match stated {
            StatedLength::Missing => {
                format!("the recording was never finished: the file does not tell its length, {CONSEQUENCE}")
            }
            StatedLength::Told(told) | StatedLength::Expected(told) if is_short(told.as_secs_f64()) => {
                let told = told.as_secs_f64();
                format!("the file tells a length of {told:.1} s, but goes on for {span:.1} s: {CONSEQUENCE}")
            }
            StatedLength::Expected(told) if !is_cut && is_long(told.as_secs_f64()) => {
                let told = told.as_secs_f64();
                format!(
                    "the recording was never finished: the file tells a length of {told:.1} s, but ends after {span:.1} s, {CONSEQUENCE}"
                )
            }
            StatedLength::Unneeded | StatedLength::Told(_) | StatedLength::Expected(_) => return None,
        };
        Some(Problem {
            kind: ProblemKind::Length,
            offset: None,
            time: None,
            track: None,
            message,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// Packets that begin at these seconds.
    fn problem(times: &[f64], stated: StatedLength) -> Option<String> {
        let mut span = Span::default();
        for &time in times {
            span.add_time(time);
        }
        span.compare(stated, false).map(|problem| problem.message)
    }

    const fn seconds(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    #[test]
    fn a_length_may_be_a_little_wrong() {
        let film: Vec<_> = (0..=100).map(f64::from).collect();
        for told in [91, 100, 110, 1000] {
            assert_eq!(problem(&film, StatedLength::Told(seconds(told))), None, "{told}");
        }
        assert!(problem(&film, StatedLength::Told(seconds(89))).is_some());
        assert_eq!(problem(&film, StatedLength::Expected(seconds(110))), None);
        assert!(
            problem(&film, StatedLength::Expected(seconds(112)))
                .unwrap()
                .contains("ends after 100.0 s")
        );
        assert!(problem(&film, StatedLength::Missing).is_some());
        assert_eq!(problem(&film, StatedLength::Unneeded), None);
    }

    #[test]
    fn the_last_of_a_few_pictures_may_stay_for_long() {
        let slides = [0.0, 10.0, 20.0];
        assert_eq!(problem(&slides, StatedLength::Expected(seconds(40))), None);
        assert!(problem(&slides, StatedLength::Expected(seconds(41))).is_some());
        assert_eq!(problem(&[0.0], StatedLength::Missing), None);
        assert_eq!(problem(&[0.0, 0.9], StatedLength::Told(seconds(0))), None);
    }

    #[test]
    fn a_length_may_count_from_zero_or_from_the_first_picture() {
        let late: Vec<_> = (3600..3700).map(f64::from).collect();
        for told in [99, 3700] {
            assert_eq!(problem(&late, StatedLength::Expected(seconds(told))), None, "{told}");
        }
    }
}
