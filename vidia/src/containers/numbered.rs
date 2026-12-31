//! Bare streams have no times: their packets are numbered in the order of decoding, one picture after the other.

use crate::media::{TimeBase, Track};
#[cfg(feature = "edit")]
use crate::{
    error::{Error, Result},
    media::MediaInfo,
};

/// As ffmpeg takes it for streams that do not tell.
const USUAL_RATE: (u32, u32) = (25, 1);

/// Where a key packet begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Start {
    pub(super) position: usize,
    pub(super) number: i64,
}

/// Counts the packets while a file is read and remembers those that decoding can start with.
#[derive(Debug, Clone, Default)]
pub(super) struct Numbers {
    next: i64,
    keys: Vec<Start>,
}

impl Numbers {
    /// The number of the packet that begins there.
    pub(super) fn take(&mut self, position: usize, key: bool) -> i64 {
        let number = self.next;
        self.next += 1;
        if key && self.keys.last().is_none_or(|last| last.number < number) {
            self.keys.push(Start { position, number });
        }
        number
    }

    pub(super) const fn next(&self) -> i64 {
        self.next
    }

    /// The last key packet up to a number among those read so far.
    pub(super) fn key_before(&self, number: i64) -> Option<Start> {
        let behind = self.keys.partition_point(|key| key.number <= number);
        self.keys.get(behind.checked_sub(1)?).copied()
    }

    pub(super) const fn go_to(&mut self, number: i64) {
        self.next = number;
    }
}

fn is_sensible((pictures, seconds): (u32, u32)) -> bool {
    /// Clocks that count something else than pictures.
    const HIGHEST: u32 = 1000;
    pictures > 0 && seconds > 0 && pictures.div_ceil(seconds) <= HIGHEST && seconds / pictures <= 1
}

/// Tells how long the pictures of a stream last: so many of them in so many seconds.
pub(super) fn set_rate(track: &mut Track, told: Option<(u32, u32)>) {
    let (pictures, seconds) = told.filter(|&rate| is_sensible(rate)).unwrap_or(USUAL_RATE);
    track.time_base = TimeBase::new(seconds, pictures);
    track.nominal_frame_rate = Some(f64::from(pictures) / f64::from(seconds));
}

/// Replaces the rate of a stream by one that somebody else knows.
#[cfg(feature = "edit")]
pub(super) fn replace_rate(info: &mut MediaInfo, rate: (u32, u32)) -> Result<()> {
    if !is_sensible(rate) {
        return Err(Error::Unsupported(format!("{} pictures in {} s", rate.0, rate.1)));
    }
    for track in &mut info.tracks {
        set_rate(track, Some(rate));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_found_again() {
        let mut numbers = Numbers::default();
        for (position, key) in [(0, true), (7, false), (9, true), (12, false)] {
            numbers.take(position, key);
        }
        assert_eq!(numbers.key_before(1), Some(Start { position: 0, number: 0 }));
        assert_eq!(numbers.key_before(3), Some(Start { position: 9, number: 2 }));
        numbers.go_to(2);
        assert_eq!((numbers.take(9, true), numbers.keys.len()), (2, 2));
        assert_eq!(Numbers::default().key_before(5), None);
    }
}
