//! Where frames belong whose container tells times: those only count behind damage, and show how much was lost.

use core::{iter::Peekable, slice};

use crate::input::ToldTime;

const TIME_MASK: u64 = (1 << 33) - 1;
/// A longer gap in seconds is a clock that was set anew.
const LONGEST_GAP: u64 = 60;
/// Parts of a second, the length of the shortest packets.
const LEAST_LOSS: u64 = 400;

pub(super) struct Clock<'a> {
    told_times: Peekable<slice::Iter<'a, ToldTime>>,
    sample_rate: u64,
    /// Samples up to the end of the last frame.
    position: u64,
    /// The last time that was told, and its sample.
    known: Option<(u64, u64)>,
    is_behind_loss: bool,
}

impl<'a> Clock<'a> {
    pub(super) fn new(told_times: &'a [ToldTime], sample_rate: u32) -> Self {
        Self {
            told_times: told_times.iter().peekable(),
            sample_rate: sample_rate.into(),
            position: 0,
            known: None,
            is_behind_loss: false,
        }
    }

    /// The first sample of the next frame, which lies at `offset` of the stream.
    pub(super) fn start_of(&mut self, offset: u64, samples: u32, is_behind_loss: bool) -> u64 {
        self.is_behind_loss |= is_behind_loss;
        let mut told = None;
        while let Some(time) = self.told_times.next_if(|told| told.place <= offset) {
            self.is_behind_loss |= time.is_behind_loss;
            told = Some(time.time);
        }
        if let Some(told) = told {
            if let Some((time, start)) = self.known.filter(|_| self.is_behind_loss) {
                let ticks = told.wrapping_sub(time) & TIME_MASK;
                let passed = ticks.saturating_mul(self.sample_rate) / ToldTime::TIME_RATE;
                let lost = start.saturating_add(passed).saturating_sub(self.position);
                if (self.sample_rate / LEAST_LOSS..=LONGEST_GAP * self.sample_rate).contains(&lost) {
                    self.position += lost;
                }
            }
            self.known = Some((told, self.position));
            self.is_behind_loss = false;
        }
        let start = self.position;
        self.position += u64::from(samples);
        start
    }
}
