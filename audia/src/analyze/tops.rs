//! Finds sound that was cut off at full scale and made quieter afterwards: rows of equal samples at the highest level of the whole file.

use alloc::{vec, vec::Vec};
use core::slice::ChunksExact;

use super::levels::LEAST_CLIPPED;

/// A single flat top may be chance.
const LEAST_ROWS: u64 = 3;
/// How far samples of a row may be from each other, as a part of the highest level: rounding, and the two ends of integers.
const TOLERANCE: f32 = 1.0 / 8192.0;
/// The same for rounding to 16 bits, whatever the level.
const ROUNDING: f32 = 1.0 / 32768.0;
/// How far the samples beside a row have to be from it. A soft wave of low frequency has flat tops too, but gets there in small steps.
const EDGE: f32 = 1.0 / 100.0;
/// In quieter sound the steps of rounding are too coarse to tell anything.
const LEAST_PEAK: f32 = 0.05;

#[derive(Debug, Clone, Copy, Default)]
struct Row {
    last: f32,
    samples: u64,
    has_edge: bool,
}

/// The highest level so far and how often the sound stays there.
#[derive(Debug, Default)]
pub(super) struct FlatTops {
    peak: f32,
    count: u64,
    /// One for each channel.
    rows: Vec<Row>,
}

impl FlatTops {
    /// Begins a part with another number of channels or another rate.
    pub(super) fn start(&mut self, channels: usize) {
        self.rows = vec![Row::default(); channels];
    }

    /// `block_peak` is the largest of the samples.
    pub(super) fn push(&mut self, mut frames: ChunksExact<'_, f32>, block_peak: f32) {
        if block_peak < self.lowest() && self.rows.iter().all(|row| row.samples == 0) {
            if let Some(frame) = frames.next_back() {
                for (row, &sample) in self.rows.iter_mut().zip(frame) {
                    row.last = sample;
                }
            }
            return;
        }
        for frame in frames {
            for index in 0..self.rows.len() {
                if let Some(&sample) = frame.get(index) {
                    self.add(index, sample);
                }
            }
        }
    }

    fn lowest(&self) -> f32 {
        self.peak - self.tolerance()
    }

    fn tolerance(&self) -> f32 {
        self.peak * TOLERANCE + ROUNDING
    }

    fn add(&mut self, index: usize, sample: f32) {
        let level = sample.abs();
        if level > self.peak + self.tolerance() {
            self.peak = level;
            self.count = 0;
            self.rows.iter_mut().for_each(|row| row.samples = 0);
        }
        let (lowest, edge) = (self.lowest(), self.peak * EDGE);
        let Some(row) = self.rows.get_mut(index) else {
            return;
        };
        let step = (sample - row.last).abs();
        let is_other_side = (sample < 0.0) != (row.last < 0.0);
        if row.samples > 0 && (level < lowest || is_other_side) {
            self.count += u64::from(row.samples >= LEAST_CLIPPED && row.has_edge && step > edge);
            row.samples = 0;
        }
        if level >= lowest {
            if row.samples == 0 {
                row.has_edge = step > edge;
            }
            row.samples += 1;
        }
        row.last = sample;
    }

    /// The level, unless the sound reaches full scale or has no flat tops.
    pub(super) fn finish(&self) -> Option<f32> {
        let is_quieter = (LEAST_PEAK..1.0 - self.tolerance()).contains(&self.peak);
        (is_quieter && self.count >= LEAST_ROWS).then_some(self.peak)
    }
}
