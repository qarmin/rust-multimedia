//! Files of which something else is told than their demuxer knows: the estimated length of long ones, with how times in some places give it, names of tracks from an outer container, and silence in front of the sound.

use alloc::{boxed::Box, vec::Vec};

use super::{ContainerFormat, Demuxer, StatedLength};
#[cfg(feature = "mpegts")]
use crate::input::ToldTime;
use crate::{
    error::Result,
    media::{Packet, Track, TrackLabel},
    problem::Problems,
};

/// Units of the times in a second.
#[cfg(feature = "mpegts")]
const TICKS: f64 = 90_000.0;
/// Times start again after 33 bits.
#[cfg(feature = "mpegts")]
const TIME_MASK: u64 = (1 << 33) - 1;

/// Units between two times, `None` when the second one is the earlier one.
#[cfg(feature = "mpegts")]
fn passed(from: u64, to: u64) -> Option<u64> {
    let ticks = to.wrapping_sub(from) & TIME_MASK;
    (ticks <= TIME_MASK / 2).then_some(ticks)
}

/// What was measured in the places so far.
#[cfg(feature = "mpegts")]
#[derive(Default)]
pub(super) struct Measured {
    /// Bytes of sound between units, and the time they take.
    bytes: u64,
    ticks: u64,
    /// The last unit, and the time from the first one of the file to it.
    latest: Option<u64>,
    all_ticks: u64,
    /// Bytes of sound from the last unit on.
    rest: u64,
}

#[cfg(feature = "mpegts")]
impl Measured {
    /// Units of a place and its bytes of sound. The places have to come in their order. `false` when a time goes back.
    pub(super) fn add(&mut self, units: &[ToldTime], size: u64) -> bool {
        let (Some(first), Some(last)) = (units.first(), units.last()) else {
            return true;
        };
        let goes_on = |pair: &[ToldTime]| matches!(pair, [one, two] if passed(one.time, two.time).is_some());
        if !units.windows(2).all(goes_on) {
            return false;
        }
        let since_latest = self.latest.map_or(Some(0), |latest| passed(latest, first.time));
        let (Some(before), Some(ticks)) = (since_latest, passed(first.time, last.time)) else {
            return false;
        };
        self.bytes += last.place - first.place;
        self.ticks += ticks;
        self.all_ticks += before + ticks;
        self.latest = Some(last.time);
        self.rest = size.saturating_sub(last.place);
        true
    }

    /// Seconds of the whole file and bytes in each of them.
    pub(super) fn finish(&self) -> Option<(f64, f64)> {
        if self.bytes == 0 || self.ticks == 0 {
            return None;
        }
        let rate = self.bytes as f64 / (self.ticks as f64 / TICKS);
        Some((self.all_ticks as f64 / TICKS + self.rest as f64 / rate, rate))
    }
}

/// Another stream of sound than the first one, whose times do not decide whether the file has to be counted.
#[cfg(all(feature = "std", feature = "mpegts"))]
#[derive(Default)]
pub(super) struct Beside {
    measured: Measured,
    is_doubtful: bool,
}

#[cfg(all(feature = "std", feature = "mpegts"))]
impl Beside {
    /// The same as [`Measured::add`]. Behind a time that goes back nothing more is measured.
    pub(super) fn add(&mut self, units: &[ToldTime], size: u64) {
        self.is_doubtful = self.is_doubtful || !self.measured.add(units, size);
    }

    /// Seconds and bytes of the whole stream, `None` when nothing was measured. A stream with doubtful times lasts as long as the first one.
    pub(super) fn finish(&self, first_seconds: f64) -> Option<(f64, u64)> {
        let (seconds, bytes_per_second) = self.measured.finish()?;
        let seconds = if self.is_doubtful { first_seconds } else { seconds };
        Some((seconds, (seconds * bytes_per_second) as u64))
    }
}

/// The start of a file with the description of all of it.
pub(super) struct Described<'a> {
    begin: Box<dyn Demuxer + 'a>,
    tracks: Vec<Track>,
    /// Ticks by which everything comes later than `begin` tells.
    delay: i64,
}

impl<'a> Described<'a> {
    pub(super) fn whole(begin: Box<dyn Demuxer + 'a>, seconds: f64, bytes: u64) -> Box<dyn Demuxer + 'a> {
        let mut tracks = begin.tracks().to_vec();
        for track in &mut tracks {
            track.samples = Some((seconds * f64::from(track.sample_rate)) as u64);
            track.coded_bytes = Some(bytes);
        }
        Box::new(Self {
            begin,
            tracks,
            delay: 0,
        })
    }

    /// Lets the only track begin after so much silence.
    #[cfg(feature = "avi")]
    pub(super) fn later(begin: Box<dyn Demuxer + 'a>, seconds: f64) -> Box<dyn Demuxer + 'a> {
        let mut tracks = begin.tracks().to_vec();
        let mut delay = 0;
        for track in &mut tracks {
            let samples = (seconds * f64::from(track.sample_rate) + 0.5) as u64;
            track.samples = track.samples.map(|own| own.saturating_add(samples));
            delay = track
                .time_base
                .ticks_of_samples(samples.cast_signed(), track.sample_rate);
        }
        Box::new(Self { begin, tracks, delay })
    }

    /// Gives the same name to all tracks.
    pub(super) fn labelled(begin: Box<dyn Demuxer + 'a>, label: &TrackLabel) -> Box<dyn Demuxer + 'a> {
        let mut tracks = begin.tracks().to_vec();
        for track in &mut tracks {
            track.label = label.clone();
        }
        Box::new(Self {
            begin,
            tracks,
            delay: 0,
        })
    }
}

impl Demuxer for Described<'_> {
    fn format(&self) -> ContainerFormat {
        self.begin.format()
    }

    fn source_size(&self) -> u64 {
        self.begin.source_size()
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        let packet = self.begin.next_packet()?;
        Ok(packet.map(|packet| Packet {
            time: packet.time.map(|time| time.saturating_add(self.delay)),
            ..packet
        }))
    }

    fn seek(&mut self, track: u32, time: i64) -> Result<()> {
        self.begin.seek(track, time.saturating_sub(self.delay))
    }

    fn stated_length(&self) -> StatedLength {
        self.begin.stated_length()
    }

    fn take_problems(&mut self) -> Problems {
        self.begin.take_problems()
    }

    fn verify_whole(&mut self) -> Result<()> {
        self.begin.verify_whole()
    }
}

#[cfg(all(test, feature = "mpegts"))]
mod tests {
    use super::*;

    #[test]
    fn times_go_on_behind_their_largest_number() {
        assert_eq!(passed(100, 90_100), Some(90_000));
        assert_eq!(passed(TIME_MASK, 9), Some(10));
        assert_eq!(passed(90_100, 100), None);
    }

    #[test]
    fn places_add_up_to_the_whole_file() {
        let units = |times: [u64; 2]| {
            [0, 1000].into_iter().zip(times).map(|(place, time)| ToldTime {
                place,
                time,
                is_behind_loss: false,
                bytes_per_second: 0,
            })
        };
        let units = |times| units(times).collect::<Vec<_>>();
        let mut measured = Measured::default();
        assert!(measured.add(&units([TIME_MASK - 44_999, 45_000]), 2000));
        assert!(measured.add(&units([855_000, 945_000]), 2000));
        let (seconds, rate) = measured.finish().unwrap();
        assert!((seconds - 12.0).abs() < 0.001, "{seconds}");
        assert!((rate - 1000.0).abs() < 0.1, "{rate}");
        assert!(!measured.add(&units([0, 90_000]), 2000));
        #[cfg(feature = "std")]
        {
            let mut beside = Beside::default();
            assert_eq!(beside.finish(100.0), None);
            beside.add(&units([90_000, 180_000]), 2000);
            assert_eq!(beside.finish(100.0), Some((2.0, 2000)));
            beside.add(&units([0, 90_000]), 2000);
            assert_eq!(beside.finish(100.0), Some((100.0, 100_000)));
        }
    }
}
