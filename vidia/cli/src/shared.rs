//! Arguments that mean the same in every command that has them.

use std::{num::NonZeroUsize, ops::Range, thread, time::Duration};

use vidia::{Cancel, Existing, Limits, Threads, containers, edit::Parts, media::TrackKind};

#[derive(clap::Args)]
pub(crate) struct ThreadArgs {
    /// Threads to use, by default one for every processor
    #[arg(long, value_name = "COUNT")]
    threads: Option<NonZeroUsize>,
}

impl ThreadArgs {
    pub(crate) fn get(&self) -> Threads {
        Threads::new(self.count())
    }

    pub(crate) fn count(&self) -> usize {
        let count = self.threads.or_else(|| thread::available_parallelism().ok());
        count.map_or(1, NonZeroUsize::get)
    }
}

#[derive(clap::Args)]
pub(crate) struct ReplaceArgs {
    /// Replace files that exist
    #[arg(long)]
    force: bool,
}

impl ReplaceArgs {
    pub(crate) const fn existing(&self) -> Existing {
        if self.force { Existing::Replace } else { Existing::Keep }
    }
}

/// What of a file gets into the new one.
#[derive(clap::Args)]
pub(crate) struct SelectionArgs {
    /// Parts to keep, as in 10-20,1:30-2:05.5; without a start or an end they reach to that of the video
    #[arg(long, value_parser = parse_part, value_delimiter = ',')]
    keep: Vec<Range<Duration>>,
    /// Parts to leave out instead
    #[arg(long, value_parser = parse_part, value_delimiter = ',', conflicts_with = "keep")]
    remove: Vec<Range<Duration>>,
    /// Numbers of tracks to leave out, as `vidia probe` lists them
    #[arg(long, value_delimiter = ',')]
    drop_track: Vec<u32>,
    /// Leave out all sound
    #[arg(long)]
    no_sound: bool,
}

impl SelectionArgs {
    pub(crate) fn parts(&self) -> Parts {
        match (self.keep.is_empty(), self.remove.is_empty()) {
            (false, _) => Parts::Keep(self.keep.clone()),
            (true, false) => Parts::Remove(self.remove.clone()),
            (true, true) => Parts::All,
        }
    }

    pub(crate) fn dropped_tracks(&self, data: &[u8]) -> vidia::Result<Vec<u32>> {
        let mut dropped = self.drop_track.clone();
        if self.no_sound {
            let demuxer = containers::open(data, Limits::default(), &Cancel::default())?;
            let tracks = demuxer.info().tracks.iter();
            let sounds = tracks.filter(|track| matches!(track.kind, TrackKind::Audio { .. }));
            dropped.extend(sounds.map(|track| track.id));
        }
        Ok(dropped)
    }
}

/// Seconds, or minutes or hours in front of them, as in `1:02:03.5`.
pub(crate) fn parse_time(text: &str) -> Result<Duration, String> {
    let mut seconds = 0.0;
    for part in text.split(':') {
        let part: f64 = part.parse().map_err(|error| format!("{part:?}: {error}"))?;
        seconds = seconds * 60.0 + part;
    }
    Duration::try_from_secs_f64(seconds).map_err(|error| error.to_string())
}

fn parse_part(text: &str) -> Result<Range<Duration>, String> {
    let (start, end) = text.split_once('-').ok_or("a part looks like 1:20-2:05.5")?;
    let start = if start.is_empty() {
        Duration::ZERO
    } else {
        parse_time(start)?
    };
    let end = if end.is_empty() {
        Duration::MAX
    } else {
        parse_time(end)?
    };
    if start < end {
        Ok(start..end)
    } else {
        Err("a part ends behind its start".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_parts() {
        assert_eq!(parse_time("1:02:03.5").unwrap(), Duration::from_millis(3_723_500));
        assert_eq!(
            parse_part("10-1:20").unwrap(),
            Duration::from_secs(10)..Duration::from_secs(80)
        );
        assert_eq!(parse_part("5-").unwrap(), Duration::from_secs(5)..Duration::MAX);
        for wrong in ["5", "9-3", "x-3", "-1--2"] {
            parse_part(wrong).unwrap_err();
        }
    }
}
