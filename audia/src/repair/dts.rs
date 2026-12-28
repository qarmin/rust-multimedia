//! Copies the whole frames of DTS. Silent ones cannot be written, because the coded sound is not understood, so what is damaged is left out.

use super::{Change, ChangeKind, Changes, DamagedSound, RepairOptions, run::Run};
use crate::{
    containers::{Demuxer, dts::open_dts},
    error::{Error, ErrorKind, Result},
    input::Input,
    output::Output,
};

pub(super) fn write(
    input: Input<'_>,
    start: u64,
    mut out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let mut demuxer = open_dts(input, start)?;
    let track = demuxer.track().clone();
    let size = demuxer.source_size();
    let mut expected = demuxer.next_time();
    let mut foreign = None;
    let mut has_good_frame = false;
    loop {
        let packet = match demuxer.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(error) if error.is_damage() => {
                foreign = foreign.or(error.offset());
                continue;
            }
            Err(error) => return Err(error),
        };
        options.control.report(packet.offset, size);
        let time = packet.time.unwrap_or_default();
        let duration = packet.duration.unwrap_or_default().cast_signed();
        let (offset, data) = (packet.offset, packet.data.into_owned());
        if let Some(place) = foreign.take() {
            let mut run = Run::default();
            run.add(place, expected, time.saturating_sub(expected), &[]);
            changes.push(run.change(ChangeKind::Removed, &track));
        }
        expected = time.saturating_add(duration);
        if data.len() >= demuxer.last_bytes() {
            has_good_frame = true;
            out.write(&data)?;
            continue;
        }
        let mut run = Run::default();
        run.add(offset, time, duration, &[]);
        if options.damaged_sound == DamagedSound::Keep {
            changes.push(run.change(ChangeKind::Kept, &track));
            out.write(&data)?;
        } else {
            changes.push(run.change(ChangeKind::Removed, &track));
        }
    }
    if !has_good_frame {
        return Err(Error::new(ErrorKind::Damaged, "no frame of the file is whole"));
    }
    if foreign.is_some() {
        changes.push(Change::new(ChangeKind::ForeignBytesRemoved, foreign));
    }
    let tags = demuxer.end()..size;
    out.copy(demuxer.input(), tags)?;
    out.flush()
}
