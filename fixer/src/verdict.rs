//! What a repair did to a file, in one word.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{
    health::Health,
    repair::{CopyResult, Status},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Verdict {
    Improved,
    Same,
    Worse,
    /// More of one thing and less of another.
    Mixed,
    /// Damaged, and nothing came out.
    NotFixed,
    /// Nothing was wrong, so nothing was written.
    Untouched,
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
            Self::Mixed => "MIXED",
            Self::NotFixed => "NOT FIXED",
            Self::Untouched => "untouched",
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
            Self::Worse | Self::Mixed | Self::NotFixed | Self::Hangs | Self::Crashed | Self::Failed
        )
    }
}

pub fn judge(result: &CopyResult) -> Verdict {
    let attempt = &result.attempt;
    match (attempt.status, &result.after) {
        (Status::Failed, _) => Verdict::Failed,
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

fn compare(before: &Health, after: &Health) -> Verdict {
    let (before_errors, after_errors) = (effective_errors(before), effective_errors(after));
    let more = after.units > before.units;
    let less = after.units < before.units;
    let fewer_errors = after_errors < before_errors;
    let more_errors = after_errors > before_errors;
    match (more || fewer_errors, less || more_errors) {
        (true, true) => Verdict::Mixed,
        (true, false) => Verdict::Improved,
        (false, true) => Verdict::Worse,
        (false, false) => Verdict::Same,
    }
}

/// A file that cannot be read is worse than any count of errors.
const fn effective_errors(health: &Health) -> u64 {
    if health.readable { health.errors } else { u64::MAX }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kind::Kind;

    fn health(units: u64, errors: u64) -> Health {
        Health {
            kind: Kind::Video,
            readable: true,
            units,
            errors,
            note: None,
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
    fn equal_is_the_same_and_a_trade_is_mixed() {
        assert_eq!(compare(&health(10, 5), &health(10, 5)), Verdict::Same);
        assert_eq!(compare(&health(10, 5), &health(20, 9)), Verdict::Mixed);
    }
}
