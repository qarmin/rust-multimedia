//! Times as the player writes them.

const MINUTE: u64 = 60;
const HOUR: u64 = 60 * MINUTE;

/// `m:ss`, or `h:mm:ss` when the whole video lasts an hour or more.
fn written(seconds: f64, with_hours: bool) -> String {
    let all = seconds.max(0.0) as u64;
    let (hours, minutes, seconds) = (all / HOUR, all / MINUTE % 60, all % MINUTE);
    if with_hours {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// The time and the length, `0:07 / 1:30`.
pub fn position_text(seconds: f64, duration: f64) -> String {
    let with_hours = duration.max(seconds) >= HOUR as f64;
    format!("{} / {}", written(seconds, with_hours), written(duration, with_hours))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hours_appear_only_in_long_videos() {
        assert_eq!(position_text(7.99, 90.0), "0:07 / 1:30");
        assert_eq!(position_text(61.0, 3600.0), "0:01:01 / 1:00:00");
        assert_eq!(position_text(-0.1, 0.5), "0:00 / 0:00");
    }
}
