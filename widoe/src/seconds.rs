//! Times inside of the library are seconds as `f64`, which can be negative; what programs see is a [`Duration`].

use std::time::Duration;

/// Times in front of the start become zero.
pub(crate) fn as_duration(seconds: f64) -> Duration {
    Duration::try_from_secs_f64(seconds).unwrap_or_default()
}
