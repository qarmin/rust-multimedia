use alloc::{vec, vec::Vec};
use core::{ops::Range, slice::ChunksExact, time::Duration};

use super::PartPlace;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::samples::{AudioSpec, SampleFormat};

/// Parts that are listed; the others are only counted.
const MOST_LISTED: usize = 100;
/// One or two samples at the limit are common in loud music that is not clipped.
pub(super) const LEAST_CLIPPED: u64 = 3;

/// Parts of the sound with something in common.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Places {
    /// The first 100 of them, in the order of the sound.
    pub listed: Vec<Range<Duration>>,
    pub count: u64,
    /// Time of all of them together.
    pub total: Duration,
}

impl Places {
    fn push(&mut self, place: Range<Duration>) {
        self.count += 1;
        self.total = self.total.saturating_add(place.end.saturating_sub(place.start));
        if self.listed.len() < MOST_LISTED {
            self.listed.push(place);
        }
    }
}

/// Finds rows of samples at the limit. Rows of several channels at the same time are one place.
pub(super) struct Clipping {
    limit: f32,
    /// For each channel the length of its row, below 0 when the samples are negative.
    rows: Vec<i64>,
    /// Where the place that goes on began.
    begin: Option<u64>,
}

impl Clipping {
    pub(super) fn new(spec: AudioSpec) -> Self {
        let limit = match spec.format {
            // The largest positive number; the negative ones reach one further.
            SampleFormat::Int { bits } => 1.0 - 0.5_f32.powi(i32::from(bits) - 1),
            SampleFormat::F32 | SampleFormat::F64 => 1.0,
        };
        Self {
            limit,
            rows: vec![0; usize::from(spec.channels.count())],
            begin: None,
        }
    }

    /// `peak` is the largest of the samples, `start` the number of the first one.
    pub(super) fn push(
        &mut self,
        frames: ChunksExact<'_, f32>,
        peak: f32,
        start: u64,
        place: PartPlace,
        found: &mut Places,
    ) {
        if peak < self.limit && self.rows.iter().all(|&row| row == 0) {
            return;
        }
        for (frame, number) in frames.zip(start..) {
            let mut longest = 0;
            for (&sample, row) in frame.iter().zip(&mut self.rows) {
                *row = if sample >= self.limit {
                    row.max(&mut 0).saturating_add(1)
                } else if sample <= -self.limit {
                    row.min(&mut 0).saturating_sub(1)
                } else {
                    0
                };
                longest = longest.max(row.unsigned_abs());
            }
            if longest < LEAST_CLIPPED {
                self.finish(number, place, found);
            } else if self.begin.is_none() {
                self.begin = Some((number + 1).saturating_sub(longest));
            }
        }
    }

    pub(super) fn finish(&mut self, end: u64, place: PartPlace, found: &mut Places) {
        if let Some(begin) = self.begin.take() {
            found.push(place.times(begin..end));
        }
    }
}

/// Finds parts in which all channels are quiet.
pub(super) struct Silence {
    level: f32,
    /// Where the part that goes on began.
    begin: Option<u64>,
}

impl Silence {
    pub(super) const fn new(level: f32) -> Self {
        Self { level, begin: None }
    }

    pub(super) fn push(
        &mut self,
        frames: ChunksExact<'_, f32>,
        start: u64,
        place: PartPlace,
        min: Duration,
        found: &mut Places,
    ) {
        for (frame, number) in frames.zip(start..) {
            let is_silent = frame.iter().all(|sample| sample.abs() < self.level || sample.is_nan());
            match self.begin {
                None if is_silent => self.begin = Some(number),
                Some(_) if !is_silent => self.finish(number, place, min, found),
                _ => {}
            }
        }
    }

    pub(super) fn finish(&mut self, end: u64, place: PartPlace, min: Duration, found: &mut Places) {
        if let Some(begin) = self.begin.take()
            && samples_long_enough(begin..end, place, min)
        {
            found.push(place.times(begin..end));
        }
    }
}

fn samples_long_enough(samples: Range<u64>, place: PartPlace, min: Duration) -> bool {
    let Range { start, end } = place.times(samples);
    end > start && end.saturating_sub(start) >= min
}
