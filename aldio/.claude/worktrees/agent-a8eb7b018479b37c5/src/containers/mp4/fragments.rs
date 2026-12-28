//! Boxes `moof`, which describe the samples of a piece of the file.

use std::ops::Range;

use super::{
    boxes::{self, BoxPlace},
    movie::SoundTrack,
};
use crate::{error::Result, input::Input};

/// What the samples of a track are when their fragment does not say it.
#[derive(Debug, Clone, Copy, Default)]
struct Defaults {
    track: u32,
    duration: u32,
    bytes: u32,
}

const FULL_BOX_BYTES: usize = 4;

/// Adds the samples of all fragments to the tables of the tracks.
pub(super) fn read(
    input: &mut Input<'_>,
    movie: &Range<u64>,
    fragments: &[BoxPlace],
    tracks: &mut [SoundTrack],
) -> Result<()> {
    if fragments.is_empty() {
        return Ok(());
    }
    let mut defaults = Vec::new();
    if let Some(extends) = boxes::find(input, movie, &[*b"mvex"])? {
        for part in boxes::all(input, extends.body)? {
            if part.kind == *b"trex" {
                let mut fields = part.read(input, "the defaults of fragments")?;
                fields.bytes(FULL_BOX_BYTES)?;
                let track = fields.u32()?;
                fields.u32()?;
                defaults.push(Defaults {
                    track,
                    duration: fields.u32()?,
                    bytes: fields.u32()?,
                });
            }
        }
    }
    for track in &mut *tracks {
        track.table.list_sizes();
    }
    for fragment in fragments {
        for part in boxes::all(input, fragment.body.clone())? {
            if part.kind == *b"traf" {
                read_track_fragment(input, fragment.start, &part.body, &defaults, tracks)?;
            }
        }
    }
    Ok(())
}

fn read_track_fragment(
    input: &mut Input<'_>,
    fragment_start: u64,
    place: &Range<u64>,
    defaults: &[Defaults],
    tracks: &mut [SoundTrack],
) -> Result<()> {
    let parts = boxes::all(input, place.clone())?;
    let Some(header) = parts.iter().find(|part| part.kind == *b"tfhd") else {
        return Ok(());
    };
    let mut fields = header.read(input, "the header of a fragment")?;
    let flags = fields.u32()?;
    let number = fields.u32()?;
    let Some(track) = tracks.iter_mut().find(|track| track.number == number) else {
        return Ok(());
    };
    let mut defaults = defaults
        .iter()
        .find(|defaults| defaults.track == number)
        .copied()
        .unwrap_or_default();
    let base = if flags & 1 != 0 { fields.u64()? } else { fragment_start };
    if flags & 2 != 0 {
        fields.u32()?;
    }
    if flags & 8 != 0 {
        defaults.duration = fields.u32()?;
    }
    if flags & 0x10 != 0 {
        defaults.bytes = fields.u32()?;
    }
    let mut next = base;
    for part in &parts {
        match &part.kind {
            b"tfdt" => {
                let mut fields = part.read(input, "the time of a fragment")?;
                let is_long = fields.array::<FULL_BOX_BYTES>()?.first() == Some(&1);
                let time = if is_long {
                    fields.u64()?
                } else {
                    u64::from(fields.u32()?)
                };
                track.table.go_to_time(i64::try_from(time).unwrap_or(i64::MAX));
            }
            b"trun" => next = read_run(input, part, (base, next), defaults, track)?,
            _ => {}
        }
    }
    Ok(())
}

/// Returns the end of the samples in the file.
fn read_run(
    input: &mut Input<'_>,
    run: &BoxPlace,
    (base, next): (u64, u64),
    defaults: Defaults,
    track: &mut SoundTrack,
) -> Result<u64> {
    let size = input.size();
    let cancel = input.control().cancel.clone();
    let mut fields = run.read(input, "the samples of a fragment")?;
    let flags = fields.u32()?;
    let count = fields.u32()?;
    let start = if flags & 1 != 0 {
        base.saturating_add_signed(i64::from(fields.u32()?.cast_signed()))
    } else {
        next
    };
    if flags & 4 != 0 {
        fields.u32()?;
    }
    let [has_duration, has_bytes, has_flags, has_offset] = [0x100, 0x200, 0x400, 0x800].map(|flag| flags & flag != 0);
    let entry_bytes = 4 * [has_duration, has_bytes, has_flags, has_offset]
        .iter()
        .filter(|&&has| has)
        .count();
    // Samples that nothing describes one by one still have to be in the file.
    let most = fields.left().checked_div(entry_bytes).map_or_else(
        || size.checked_div(u64::from(defaults.bytes)).unwrap_or(0),
        |count| count as u64,
    );
    let samples = (0..u64::from(count).min(most)).map_while(|_| {
        let mut sample = (defaults.duration, defaults.bytes);
        if has_duration {
            sample.0 = fields.u32().ok()?;
        }
        if has_bytes {
            sample.1 = fields.u32().ok()?;
        }
        for has in [has_flags, has_offset] {
            if has {
                fields.u32().ok()?;
            }
        }
        Some(sample)
    });
    track.table.add_fragment(start, samples, &cancel)
}
