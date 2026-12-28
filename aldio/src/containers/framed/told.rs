//! Times that a container tells for some of the frames show how much sound was lost in front of them.

use super::{FramedDemuxer, Place, Step, Syntax, TICKS, duration};
use crate::{
    error::Result,
    input::{Input, ToldTime},
};

const TIME_RATE: u128 = ToldTime::TIME_RATE as u128;
const TIME_MASK: u64 = (1 << 33) - 1;
/// Frames behind damage that are looked at until one has a time.
const LOOK_FRAMES: usize = 64;
/// A longer gap is a clock that was set anew.
const LONGEST_GAP: i64 = 60 * TICKS as i64;

/// What is known at a place about the times of the container.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Told {
    /// Where the last frame began, or damage ended. `None` at the start.
    last: Option<u64>,
    /// The last frame with a time: that of the container and the one in ticks.
    known: Option<(u64, i64)>,
}

impl Told {
    /// `offset` and `time` are those of the frame.
    pub(super) fn behind_frame(self, input: &Input<'_>, offset: u64, time: i64) -> Self {
        Self {
            last: Some(offset),
            known: self.own(input, offset).map(|told| (told.time, time)).or(self.known),
        }
    }

    /// The time that the container tells for the frame at `offset`: that of the first one that begins at a place.
    fn own(self, input: &Input<'_>, offset: u64) -> Option<ToldTime> {
        let times = &input.told_times;
        let index = times.partition_point(|told| told.place <= offset);
        let told = times.get(index.checked_sub(1)?).copied();
        let told = told.filter(|told| self.last.is_none_or(|last| last < told.place));
        told.map(|told| told.for_frame(offset))
    }

    /// The time in ticks that belongs to a later one of the container.
    fn ticks_at(self, told: ToldTime) -> Option<i64> {
        let (from, time) = self.known?;
        let passed = u128::from(told.time.wrapping_sub(from) & TIME_MASK) * u128::from(TICKS) / TIME_RATE;
        Some(time.saturating_add(i64::try_from(passed).unwrap_or(i64::MAX)))
    }
}

impl<S: Syntax> FramedDemuxer<'_, S> {
    /// Corrects the time behind damage that began at `start`.
    pub(super) fn ask_container(&mut self, start: Place) -> Result<()> {
        self.next.told.last = Some(self.next.offset);
        let last = self.walker.last();
        let told = self.time_told(start);
        self.walker.restart(last);
        if let Some(time) = told? {
            self.next.time = time;
        }
        Ok(())
    }

    /// When only whole frames were lost between two others, nothing but their times shows it. Returns the time of the frame at `place`, if it is a later one.
    pub(super) fn time_behind_loss(&self, place: Place) -> Option<i64> {
        let told = place.told.own(&self.input, place.offset)?;
        let time = place.told.ticks_at(told.is_behind_loss.then_some(told)?)?;
        self.behind_whole_frames(place.time, time)
            .filter(|&time| time > place.time)
    }

    /// The times are rounded, but whole frames are missing.
    fn behind_whole_frames(&self, start: i64, end: i64) -> Option<i64> {
        let lost = end.saturating_sub(start);
        let usual = self.last_duration().max(1);
        let frames = lost.saturating_add(usual / 2).div_euclid(usual);
        (frames >= 0 && lost <= LONGEST_GAP).then(|| start.saturating_add(frames * usual))
    }

    fn time_told(&mut self, start: Place) -> Result<Option<i64>> {
        let mut offset = self.next.offset;
        let index = self.input.told_times.partition_point(|told| told.place < offset);
        let Some(&next) = self.input.told_times.get(index) else {
            return Ok(None);
        };
        let mut between = 0;
        let mut frames = 0;
        while offset < next.place {
            let Step::Frame(frame) = self.walker.step(&mut self.input, offset)? else {
                return Ok(None);
            };
            frames += 1;
            if frames > LOOK_FRAMES {
                return Ok(None);
            }
            offset += frame.bytes as u64;
            between += duration(self.walker.syntax(), &frame.header);
        }
        let time = start.told.ticks_at(next.for_frame(offset));
        Ok(time.and_then(|time| self.behind_whole_frames(start.time, time.saturating_sub(between))))
    }
}
