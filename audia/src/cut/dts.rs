//! DTS: whole frames, which are not decoded.

use super::{Cut, CutOptions, starts_too_late};
use crate::{
    containers::{Demuxer, dts::open_dts},
    error::{Error, ErrorKind, Result},
    input::Input,
    output::Output,
    samples::time_to_samples,
};

/// The filters remember so many samples, which are missing at the start of a part.
const FILTER_SAMPLES: u64 = 512;

pub(super) fn write(input: Input<'_>, start: u64, mut out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    if options.track.is_some_and(|track| track != 0) {
        return Err(Error::new(ErrorKind::InvalidRequest, "the file has no such track"));
    }
    let mut demuxer = open_dts(input, start)?;
    let (rate, base) = (demuxer.track().sample_rate, demuxer.track().time_base);
    let all = demuxer.track().samples.unwrap_or(0);
    let wanted_start = time_to_samples(options.start, rate);
    let wanted_end = options.end.map_or(all, |end| time_to_samples(end, rate).min(all));
    if wanted_start >= wanted_end {
        return Err(starts_too_late());
    }
    let samples_at = |ticks: i64| u64::try_from(base.to_samples(ticks, rate)).unwrap_or(0);
    demuxer.seek(0, base.ticks_of_samples(wanted_start.cast_signed(), rate))?;
    let mut part: Option<(u64, u64)> = None;
    let mut packets = 0;
    while part.is_none_or(|(_, end)| end < wanted_end) {
        let Some(packet) = demuxer.next_packet()? else {
            break;
        };
        let time = packet.time.unwrap_or_default();
        let end = samples_at(time.saturating_add_unsigned(packet.duration.unwrap_or_default()));
        part = Some((part.map_or_else(|| samples_at(time), |(first, _)| first), end));
        packets += 1;
        out.write(&packet.data)?;
    }
    let (first, last) = part.ok_or_else(starts_too_late)?;
    let tags = demuxer.end()..demuxer.source_size();
    out.copy(demuxer.input(), tags)?;
    out.flush()?;
    Ok(Cut {
        sample_rate: rate,
        wanted_start,
        wanted_end,
        start: first,
        end: last,
        unsettled: if first > 0 {
            FILTER_SAMPLES.min(last.saturating_sub(first))
        } else {
            0
        },
        packets,
    })
}
