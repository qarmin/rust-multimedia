//! Writes a CAF whose sizes and table fit the sound that is there.

use super::{Expected, copy_blocks, copy_content, find, hear, settle, walk};
use crate::{
    containers::caf::remains::{Remains, header},
    error::{Error, Result},
    input::Input,
    output::Output,
    repair::{Change, ChangeKind, Changes, RepairOptions},
};

const EDIT_COUNT: [u8; 4] = [0; 4];

pub(in crate::repair) fn write(
    mut input: Input<'_>,
    start: u64,
    mut out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let input = &mut input;
    let remains = Remains::read(input, start)?;
    if let Some(bytes) = remains.block_bytes() {
        let sound = remains.region.clone();
        let len = (sound.end - sound.start) / u64::from(bytes) * u64::from(bytes);
        if len == 0 {
            return Err(Error::truncated("no sound is left", sound.end));
        }
        changes.push(Change::new(ChangeKind::SizesCorrected, Some(sound.start)));
        remains.copy_start(input, &mut out)?;
        out.write(&header(*b"data", len + EDIT_COUNT.len() as u64))?;
        out.write(&EDIT_COUNT)?;
        copy_blocks(
            input,
            &remains.track,
            sound.start..sound.start + len,
            bytes,
            (&mut out, options, changes),
        )?;
        remains.copy_end(input, &mut out)?;
        return out.flush();
    }

    let track = &remains.track;
    let region = remains.region.clone();
    let found = if let Some(starts) = &remains.packets {
        let expected: Vec<_> = starts
            .array_windows()
            .map(|&[(offset, first), (end, last)]| Expected {
                offset,
                bytes: u32::try_from(end - offset).unwrap_or(u32::MAX),
                duration: u32::try_from(last - first).unwrap_or(u32::MAX),
            })
            .collect();
        let shift = |end: u64| region.end.cast_signed().wrapping_sub(end.cast_signed());
        let mut likely = Vec::new();
        for end in [remains.declared_end, starts.last().map(|&(end, _)| end)]
            .into_iter()
            .flatten()
        {
            if shift(end) != 0 && !likely.contains(&shift(end)) {
                likely.push(shift(end));
            }
        }
        find(input, track, (region, likely, false), &expected, true)?
    } else {
        walk(input, track, region)?
    };
    let track = hear(input, track, &found)?;
    let mut inner = Changes::default();
    let sound = settle(input, &track, &found, i64::from(remains.priming), options, &mut inner)?;
    changes.push(Change::new(ChangeKind::TablesRewritten, None));
    changes.append(inner);

    remains.copy_start(input, &mut out)?;
    let bytes: u64 = sound
        .packets
        .iter()
        .map(|packet| u64::from(packet.content.bytes()))
        .sum();
    out.write(&header(*b"data", bytes + EDIT_COUNT.len() as u64))?;
    out.write(&EDIT_COUNT)?;
    let mut sizes = Vec::with_capacity(sound.packets.len());
    for packet in &sound.packets {
        copy_content(&packet.content, input, &mut out)?;
        sizes.push((packet.content.bytes(), packet.duration));
    }
    let played = sound.duration().saturating_sub(u64::from(remains.priming));
    let valid = if remains.valid == 0 {
        played
    } else {
        played.min(remains.valid)
    };
    out.write(&remains.table(&sizes, valid))?;
    remains.copy_end(input, &mut out)?;
    out.flush()
}
