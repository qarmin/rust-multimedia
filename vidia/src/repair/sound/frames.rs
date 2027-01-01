//! Coded sound, whose frames follow each other without anything between them.

use std::{collections::HashMap, ops::Range, sync::Mutex};

use super::{Gap, ReferenceSound};
use crate::{
    codecs::sound::search::{FORMATS, Format, Frame, Kind},
    error::Result,
    repair::RepairOptions,
};

/// Gaps in which the formats are tried.
const TRIALS: usize = 200;
/// Bytes at the start of a gap in which the first frame of a trial is looked for; the first gaps may have headers.
const TRIAL_REACH: usize = 1 << 12;
const FIRST_TRIAL_REACH: usize = 1 << 16;
const FIRST_TRIALS: usize = 4;
/// Frames in a row that are no accident where nothing else speaks for them.
const ENOUGH: usize = 3;
/// The same for formats with weak headers.
const MANY: usize = 12;
const LEAST_FRAMES: usize = 8;
/// Bytes without a frame after which a gap is given up.
const MOST_SKIPPED: usize = 1 << 21;
/// Frames that may be missing between two others, so that both keep their distance.
const MOST_LOST: usize = 16;

pub(super) struct Search<'s> {
    pub(super) data: &'s [u8],
    pub(super) gaps: &'s [Gap],
    /// Number of all of them.
    pub(super) pictures: usize,
    pub(super) options: &'s RepairOptions,
}

/// A frame of the track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Found {
    pub(super) range: Range<usize>,
    /// Number of the gap it lies in.
    pub(super) gap: usize,
    /// In samples.
    pub(super) time: u64,
}

pub(super) struct Frames {
    pub(super) kind: Kind,
    /// In every frame.
    pub(super) samples: u32,
    pub(super) found: Vec<Found>,
}

/// Settings with which the sound can be read. Where it is quiet, several do equally well.
pub(super) struct Readable {
    pub(super) kind: Kind,
    /// With the rates that each may stand for.
    formats: Vec<(Format, Vec<u32>)>,
}

impl Readable {
    fn rates(&self) -> Vec<u32> {
        self.formats.iter().flat_map(|(_, rates)| rates).copied().collect()
    }

    pub(super) fn format(&self, rate: Option<u32>) -> Format {
        let of_rate = rate.and_then(|rate| self.formats.iter().find(|(_, rates)| rates.contains(&rate)));
        of_rate
            .or(self.formats.first())
            .map_or(Format::Mpeg, |(format, _)| *format)
    }
}

impl Readable {
    /// The references that describe such sound.
    pub(super) fn fitting<'r>(&self, given: &[&'r ReferenceSound]) -> Vec<&'r ReferenceSound> {
        let fits = |given: &&ReferenceSound| {
            given.channels == self.kind.channels()
                && given
                    .format()
                    .is_some_and(|format| self.formats.iter().any(|(known, _)| *known == format))
        };
        given.iter().copied().filter(fits).collect()
    }

    /// Rates that the sound may have: its own, those of the references that describe it, or all that are possible.
    pub(super) fn likely_rates(&self, fitting: &[&ReferenceSound]) -> Vec<u32> {
        if let Some(own) = self.kind.rate() {
            return vec![own];
        }
        if fitting.is_empty() {
            return self.rates();
        }
        fitting.iter().map(|given| given.rate).collect()
    }
}

/// Frames that follow each other.
struct Chain {
    ranges: Vec<Range<usize>>,
    /// Nothing but zeros follows.
    is_last: bool,
}

struct Finder<'a> {
    data: &'a [u8],
    format: Format,
    kind: Kind,
}

impl Finder<'_> {
    fn frame(&self, at: usize) -> Option<Frame> {
        let frame = self.format.frame(self.data.get(at..)?)?;
        (frame.kind == self.kind).then_some(frame)
    }

    fn chain(&self, start: usize) -> Chain {
        let mut end = start;
        let mut ranges = Vec::new();
        while let Some(frame) = self.frame(end) {
            ranges.push(end..end + frame.bytes);
            end += frame.bytes;
        }
        let rest = self.data.get(end..).unwrap_or_default();
        Chain {
            is_last: !ranges.is_empty() && rest.iter().all(|&byte| byte == 0),
            ranges,
        }
    }

    const fn enough(&self) -> usize {
        if self.format.is_distinct() { ENOUGH } else { MANY }
    }

    /// Whether the frames are none only by accident: at the start of the gap one is expected.
    fn is_likely(&self, chain: &Chain, start: usize) -> bool {
        let count = chain.ranges.len();
        count >= self.enough()
            || (start == 0 && count > 0 && (chain.is_last || (count > 1 && self.format.is_distinct())))
    }

    /// All frames of a gap.
    fn frames(&self) -> Vec<Range<usize>> {
        let mut found = Vec::new();
        let mut start = 0;
        let mut skipped = 0;
        while start < self.data.len() && skipped < MOST_SKIPPED {
            let chain = self.chain(start);
            match chain.ranges.last() {
                Some(last) if self.is_likely(&chain, start) => {
                    start = last.end;
                    skipped = 0;
                    found.extend(chain.ranges);
                    if chain.is_last {
                        break;
                    }
                }
                _ => {
                    start += 1;
                    skipped += 1;
                }
            }
        }
        found
    }
}

impl<'s> Search<'s> {
    /// The format in which most of the first gaps can be read.
    pub(super) fn find(&self, given: &[&ReferenceSound]) -> Result<Option<Readable>> {
        /// Of the bytes, in parts of all of them.
        const AS_GOOD: usize = 200;
        let given = given
            .iter()
            .filter_map(|given| Some((given.format()?, vec![given.rate])));
        let usual = FORMATS.map(|(format, rates)| (format, rates.to_vec()));
        let mut all = Vec::new();
        for (format, rates) in given.chain(usual) {
            self.options.control.check()?;
            let Some(kind) = self.kind(format)? else { continue };
            let read = self.readable(format, kind)?;
            all.push((read, kind, (format, rates)));
        }
        let Some((most, kind)) = all
            .iter()
            .rev()
            .map(|(read, kind, _)| (*read, *kind))
            .max_by_key(|best| best.0)
        else {
            return Ok(None);
        };
        let formats = all
            .into_iter()
            .filter(|(read, other, _)| *other == kind && *read >= most - most / AS_GOOD)
            .map(|(.., format)| format);
        Ok((most > 0).then(|| Readable {
            kind,
            formats: formats.collect(),
        }))
    }

    /// Frames that begin in a gap and go on in the picture behind it, which cannot be one then, with those behind them. `is_unit`
    /// tells where a picture may begin.
    pub(super) fn beyond(
        &self,
        format: Format,
        kind: Kind,
        found: &[Found],
        is_unit: impl Fn(usize) -> bool,
    ) -> Vec<Range<usize>> {
        const REACH: usize = 1 << 18;
        let mut found = found.iter().peekable();
        let mut all = Vec::new();
        for (index, gap) in self.gaps.iter().enumerate() {
            let mut start = gap.range.start;
            while let Some(frame) = found.next_if(|frame| frame.gap <= index) {
                start = frame.range.end;
            }
            if start >= gap.range.end {
                continue;
            }
            let end = self.data.len().min(start.saturating_add(REACH));
            let data = self.data.get(start..end).unwrap_or_default();
            let ranges = Finder { data, format, kind }.chain(0).ranges;
            let crosses = ranges.iter().any(|range| {
                let end = start + range.end;
                start + range.start < gap.range.end && end > gap.range.end
            });
            let is_followed = ranges.len() > 1 || ranges.last().is_some_and(|last| is_unit(start + last.end));
            if crosses && is_followed {
                all.extend(ranges.into_iter().map(|range| start + range.start..start + range.end));
            }
        }
        all
    }

    fn gap(&self, gap: &Gap) -> &'s [u8] {
        self.data.get(gap.range.clone()).unwrap_or_default()
    }

    fn trials(&self) -> impl Iterator<Item = &'s [u8]> {
        self.gaps.iter().take(TRIALS).map(|gap| self.gap(gap))
    }

    /// What most of the gaps have at their start.
    fn kind(&self, format: Format) -> Result<Option<Kind>> {
        let mut counts = HashMap::<Kind, usize>::new();
        for (index, data) in self.trials().enumerate() {
            self.options.control.check()?;
            let reach = if index < FIRST_TRIALS {
                FIRST_TRIAL_REACH
            } else {
                TRIAL_REACH
            };
            let first = (0..data.len().min(reach)).find_map(|start| {
                let kind = format.frame(data.get(start..)?)?.kind;
                let finder = Finder { data, format, kind };
                let chain = finder.chain(start);
                finder.is_likely(&chain, start).then_some((kind, chain.ranges.len()))
            });
            if let Some((kind, count)) = first {
                *counts.entry(kind).or_default() += count;
            }
        }
        let usual = counts.into_iter().max_by_key(|&(_, count)| count);
        Ok(usual.map(|(kind, _)| kind))
    }

    /// Bytes of the first gaps in frames of this kind, zero when there are too few to tell.
    fn readable(&self, format: Format, kind: Kind) -> Result<usize> {
        let (mut frames, mut bytes, mut all) = (0, 0, 0);
        for data in self.trials() {
            self.options.control.check()?;
            let found = Finder { data, format, kind }.frames();
            frames += found.len();
            bytes += found.iter().map(Range::len).sum::<usize>();
            all += data.len();
        }
        let is_enough = frames >= LEAST_FRAMES && (format.is_distinct() || bytes * 4 >= all * 3);
        Ok(if is_enough { bytes } else { 0 })
    }

    pub(super) fn all(&self, format: Format, kind: Kind) -> Result<Frames> {
        let results = Mutex::new(vec![Vec::new(); self.gaps.len()]);
        self.options.threads.run(self.gaps.iter().enumerate(), |(index, gap)| {
            if self.options.control.is_cancelled() {
                return;
            }
            let data = self.gap(gap);
            let found = Finder { data, format, kind }.frames();
            if let Ok(mut results) = results.lock()
                && let Some(result) = results.get_mut(index)
            {
                *result = found;
            }
        });
        self.options.control.check()?;
        let results = results.into_inner().unwrap_or_default();
        let count: usize = results.iter().map(Vec::len).sum();
        let bytes: usize = results.iter().flatten().map(Range::len).sum();
        let usual_bytes = bytes.checked_div(count).unwrap_or(0).max(1);
        let first = results.iter().zip(self.gaps).find_map(|(ranges, gap)| {
            let frame = self.gap(gap).get(ranges.first()?.clone())?;
            format.frame(frame)
        });
        let samples = first.map_or(0, |frame| frame.samples);
        let mut found = Vec::with_capacity(count);
        let mut time = 0;
        for (index, (ranges, gap)) in results.into_iter().zip(self.gaps).enumerate() {
            let mut end = None;
            for range in ranges {
                let lost = end.map_or(0, |end: usize| (range.start - end + usual_bytes / 2) / usual_bytes);
                if lost <= MOST_LOST {
                    time += lost as u64 * u64::from(samples);
                }
                end = Some(range.end);
                found.push(Found {
                    range: gap.range.start + range.start..gap.range.start + range.end,
                    gap: index,
                    time,
                });
                time += u64::from(samples);
            }
        }
        Ok(Frames { kind, samples, found })
    }
}
