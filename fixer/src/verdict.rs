//! What a repair did to a file, in one word.

use std::{cmp::Ordering, fmt};

use serde::{Deserialize, Serialize};

use crate::{
    health::Health,
    kind::Kind,
    repair::{CopyResult, Status},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Verdict {
    Improved,
    Same,
    Worse,
    /// Fewer errors, but also less that is right.
    MoreLost,
    /// More that is right, but also more errors, or more wrong pictures that nobody noticed.
    MoreErrors,
    /// Damaged, and nothing came out.
    NotFixed,
    /// Nothing was wrong, so nothing was written.
    Untouched,
    /// The library sees nothing wrong, but pictures are missing or differ from those of the original.
    Missed,
    /// The repair did not end in time and was stopped.
    Hangs,
    /// The program of the repair died: a panic, an abort or no memory left.
    Crashed,
    /// The library gave an error.
    Failed,
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Improved => "IMPROVED",
            Self::Same => "same",
            Self::Worse => "WORSE",
            Self::MoreLost => "MORE LOST",
            Self::MoreErrors => "MORE ERRORS",
            Self::NotFixed => "NOT FIXED",
            Self::Untouched => "untouched",
            Self::Missed => "MISSED",
            Self::Hangs => "HANGS",
            Self::Crashed => "CRASHED",
            Self::Failed => "FAILED",
        })
    }
}

impl Verdict {
    /// Verdicts that need a look at the log.
    pub const fn is_bad(self) -> bool {
        matches!(
            self,
            Self::MoreLost
                | Self::MoreErrors
                | Self::Worse
                | Self::NotFixed
                | Self::Missed
                | Self::Hangs
                | Self::Crashed
                | Self::Failed
        )
    }
}

pub fn judge(result: &CopyResult) -> Verdict {
    let attempt = &result.attempt;
    let differs = |health: &Health| health.shown.is_some_and(|shown| !shown.is_whole());
    match (attempt.status, &result.after) {
        (Status::Failed, _) => Verdict::Failed,
        (Status::Healthy, _) if differs(&result.before) => Verdict::Missed,
        (Status::Healthy, _) => Verdict::Untouched,
        (Status::Unrecoverable | Status::Unsupported, _) | (_, None) => {
            if result.before.is_clean() {
                Verdict::Untouched
            } else {
                Verdict::NotFixed
            }
        }
        (_, Some(after)) => compare(&result.before, after),
    }
}

/// Pictures that equal those of the original count most, then how many are shown at all, as a damaged one is better than none, and
/// last what the library says about them.
fn compare(before: &Health, after: &Health) -> Verdict {
    let errors = effective_errors(after).cmp(&effective_errors(before));
    let (Some(was), Some(is)) = (before.shown, after.shown) else {
        return match (after.units.cmp(&before.units), errors) {
            (Ordering::Less, Ordering::Less) => Verdict::MoreLost,
            (Ordering::Less, _) | (Ordering::Equal, Ordering::Greater) => Verdict::Worse,
            (Ordering::Greater, Ordering::Greater) => Verdict::MoreErrors,
            (Ordering::Greater, _) | (Ordering::Equal, Ordering::Less) => Verdict::Improved,
            (Ordering::Equal, Ordering::Equal) => Verdict::Same,
        };
    };
    // a picture has no place for a note that a frame is damaged
    let hides_damage = after.kind != Kind::Image && after.errors == 0 && is.wrong > was.wrong;
    match (is.exact.cmp(&was.exact), is.wrong.cmp(&was.wrong)) {
        (Ordering::Less, Ordering::Less) => Verdict::MoreLost,
        (Ordering::Less, _) => Verdict::Worse,
        _ if hides_damage => Verdict::MoreErrors,
        (Ordering::Greater, _) | (Ordering::Equal, Ordering::Greater) => Verdict::Improved,
        (Ordering::Equal, _) => match errors {
            Ordering::Less => Verdict::Improved,
            Ordering::Equal => Verdict::Same,
            Ordering::Greater => Verdict::Worse,
        },
    }
}

/// A file that cannot be read is worse than any count of errors.
const fn effective_errors(health: &Health) -> u64 {
    if health.readable { health.errors } else { u64::MAX }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{pictures::Shown, repair::Attempt};

    fn health(units: u64, errors: u64) -> Health {
        Health {
            kind: Kind::Video,
            readable: true,
            units,
            errors,
            note: None,
            shown: None,
        }
    }

    fn video(errors: u64, exact: u64, wrong: u64) -> Health {
        Health {
            shown: Some(Shown { exact, wrong, of: 300 }),
            ..health(exact + wrong, errors)
        }
    }

    #[test]
    fn more_frames_and_fewer_errors_is_an_improvement() {
        assert_eq!(compare(&health(31, 12907), &health(31, 0)), Verdict::Improved);
        assert_eq!(compare(&health(2577, 6386), &health(5065, 1)), Verdict::Improved);
    }

    #[test]
    fn fewer_frames_and_more_errors_is_worse() {
        assert_eq!(compare(&health(5050, 50), &health(2502, 1541)), Verdict::Worse);
    }

    #[test]
    fn equal_is_the_same_and_a_trade_tells_its_direction() {
        assert_eq!(compare(&health(10, 5), &health(10, 5)), Verdict::Same);
        assert_eq!(compare(&health(10, 5), &health(20, 9)), Verdict::MoreErrors);
        assert_eq!(compare(&health(20, 9), &health(10, 5)), Verdict::MoreLost);
    }

    #[test]
    fn right_pictures_count_more_than_all_pictures() {
        // the damaged ones are gone, all others are still there
        assert_eq!(compare(&video(80, 21, 279), &video(0, 21, 0)), Verdict::Improved);
        assert_eq!(compare(&video(148, 200, 40), &video(0, 116, 0)), Verdict::MoreLost);
        // without an error, but nothing is right
        assert_eq!(compare(&video(9, 50, 1), &video(0, 0, 300)), Verdict::Worse);
    }

    #[test]
    fn damaged_pictures_are_better_than_none_when_they_are_said_to_be_damaged() {
        assert_eq!(compare(&video(145, 155, 1), &video(1, 205, 95)), Verdict::Improved);
        assert_eq!(compare(&video(109, 131, 1), &video(131, 131, 109)), Verdict::Improved);
        assert_eq!(compare(&video(109, 131, 1), &video(0, 140, 109)), Verdict::MoreErrors);
        assert_eq!(compare(&video(5, 131, 9), &video(5, 131, 9)), Verdict::Same);
    }

    #[test]
    fn frames_behind_a_lost_one_may_differ_in_an_animation() {
        let animation = |exact, wrong| Health {
            kind: Kind::Image,
            ..video(0, exact, wrong)
        };
        assert_eq!(compare(&animation(3, 0), &animation(8, 4)), Verdict::Improved);
        assert_eq!(compare(&animation(12, 0), &animation(1, 0)), Verdict::Worse);
    }

    #[test]
    fn damage_that_nobody_noticed_is_missed() {
        let result = |before| CopyResult {
            before,
            attempt: Attempt {
                status: Status::Healthy,
                method: "intact".to_owned(),
                output: None,
            },
            after: None,
            milliseconds: 0,
        };
        assert_eq!(judge(&result(video(0, 299, 1))), Verdict::Missed);
        assert_eq!(judge(&result(video(0, 300, 0))), Verdict::Untouched);
        assert_eq!(judge(&result(health(300, 0))), Verdict::Untouched);
    }
}
