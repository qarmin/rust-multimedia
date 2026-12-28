//! The frames at both ends of a part of FLAC, written anew without compression when only some of their samples are wanted.

use std::{borrow::Cow, ops::Range};

use super::{CutOptions, frames::Renumbering};
use crate::{
    codecs::flac::{FrameHeader, rewrite::verbatim},
    samples::{AudioBuffer, Channel, SampleFormat, time_to_samples},
};

/// Only the last frame of a file may be shorter.
const LEAST_BLOCK: usize = 16;

pub(super) struct FrameEnds {
    /// Samples of the old file.
    wanted: Range<i64>,
    /// Samples that were left out in front of the wanted ones.
    pub(super) before: i64,
    /// Those behind them.
    pub(super) behind: i64,
}

impl FrameEnds {
    pub(super) fn new(options: &CutOptions, sample_rate: u32) -> Self {
        let place = |time| i64::try_from(time_to_samples(time, sample_rate)).unwrap_or(i64::MAX);
        Self {
            wanted: place(options.start)..options.end.map_or(i64::MAX, place),
            before: 0,
            behind: 0,
        }
    }

    /// The wanted samples of a frame of `len` samples that starts at `time`.
    pub(super) fn part_of(&self, time: i64, len: usize) -> Range<usize> {
        let place = |sample: i64| usize::try_from(sample.saturating_sub(time)).unwrap_or(0).min(len);
        let (start, end) = (place(self.wanted.start), place(self.wanted.end));
        // Another frame follows one that is wanted up to its end.
        let start = if end == len {
            start.min(len.saturating_sub(LEAST_BLOCK))
        } else {
            start
        };
        if start < end { start..end } else { 0..len }
    }

    /// Replaces a frame by one with a part of its samples, and returns which of them it holds: all when it has to stay whole.
    pub(super) fn shorten(
        &mut self,
        frame: &mut Cow<'_, [u8]>,
        samples: &AudioBuffer,
        part: Range<usize>,
        numbering: &mut Renumbering,
    ) -> Range<usize> {
        let whole = 0..samples.len();
        if part == whole {
            return whole;
        }
        let Some(new) = shortened(frame, samples, part.clone()) else {
            return whole;
        };
        *frame = Cow::Owned(new);
        if part.start > 0 {
            numbering.count_samples();
            self.before += part.start as i64;
        }
        self.behind += whole.end.saturating_sub(part.end) as i64;
        part
    }
}

fn shortened(frame: &[u8], samples: &AudioBuffer, part: Range<usize>) -> Option<Vec<u8>> {
    let SampleFormat::Int { bits } = samples.spec().format else {
        return None;
    };
    let channels = samples.channels().map(|channel| match channel {
        Channel::Int(samples) => Some(samples),
        Channel::F32(_) | Channel::F64(_) => None,
    });
    let channels: Vec<_> = channels.collect::<Option<_>>()?;
    let mut new = Vec::new();
    verbatim(frame, &FrameHeader::parse(frame)?, bits, &channels, part, &mut new).then_some(new)
}
