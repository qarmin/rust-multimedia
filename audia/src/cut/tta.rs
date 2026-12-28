//! TTA: whole frames of about a second, each of which can be decoded alone.

use super::{Cut, CutOptions, starts_too_late};
use crate::{
    containers::{
        foreign_tags,
        tta::{Header, open},
    },
    error::{Error, ErrorKind, Result},
    input::Input,
    output::Output,
    samples::time_to_samples,
};

pub(super) fn write(mut input: Input<'_>, start: u64, mut out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    if options.track.is_some_and(|track| track != 0) {
        return Err(Error::new(ErrorKind::InvalidRequest, "the file has no such track"));
    }
    let (size, end) = (input.size(), foreign_tags::trailing_start(&mut input)?.max(start));
    let header = Header::parse(input.exactly(start, Header::BYTES, "the header of TTA")?, start)?;
    let entries = open(input.lend(), start)?.entries;
    let all = u64::from(header.samples);
    let wanted_start = time_to_samples(options.start, header.sample_rate);
    let wanted_end = options
        .end
        .map_or(all, |end| time_to_samples(end, header.sample_rate).min(all));
    if wanted_start >= wanted_end {
        return Err(starts_too_late());
    }
    let first = entries.partition_point(|entry| entry.time + u64::from(entry.duration) <= wanted_start);
    let behind = entries.partition_point(|entry| entry.time < wanted_end);
    let part = entries.get(first..behind).unwrap_or_default();
    let (Some(first), Some(last)) = (part.first(), part.last()) else {
        return Err(starts_too_late());
    };
    let last_end = last.time + u64::from(last.duration);
    if last_end < wanted_end {
        return Err(Error::truncated("frames of the part are missing", end));
    }
    let samples = last_end - first.time;
    out.write(&header.render(samples as u32, part.iter().map(|entry| entry.bytes)))?;
    for entry in part {
        out.copy(&mut input, entry.offset..entry.offset + u64::from(entry.bytes))?;
    }
    out.copy(&mut input, end..size)?;
    out.flush()?;
    Ok(Cut {
        sample_rate: header.sample_rate,
        wanted_start,
        wanted_end,
        start: first.time,
        end: last_end,
        unsettled: 0,
        packets: part.len() as u64,
    })
}
