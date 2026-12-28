//! Boxes `moof`, which describe the samples of a piece of the file.

use alloc::vec::Vec;
use core::ops::Range;

use super::{
    boxes::{self, BoxPlace},
    movie::SoundTrack,
    tables::SampleTable,
};
use crate::{
    error::{Error, Result},
    input::Input,
};

/// What the samples of a track are when their fragment does not say it.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Defaults {
    track: u32,
    /// Number of the entry in `stsd`.
    description: u32,
    duration: u32,
    bytes: u32,
}

const FULL_BOX_BYTES: usize = 4;
/// Samples of a run that nothing describes one by one, when the size of the source does not limit them.
const MOST_IN_STREAM: u64 = 1 << 22;

/// Adds the samples of all fragments to the tables of the tracks. Returns what is wrong with their descriptions, of which the good start counts.
pub(super) fn read(
    input: &mut Input<'_>,
    movie: &Range<u64>,
    fragments: &[BoxPlace],
    tracks: &mut [SoundTrack],
) -> Result<Vec<Error>> {
    let mut problems = Vec::new();
    if fragments.is_empty() {
        return Ok(problems);
    }
    let defaults = defaults_of(input, movie)?;
    for track in &mut *tracks {
        track.table.list_sizes();
    }
    let mut tables: Vec<_> = tracks
        .iter_mut()
        .map(|track| (track.number, &mut track.table))
        .collect();
    for fragment in fragments {
        match read_one(input, fragment, &defaults, &mut tables) {
            Err(error) if error.is_damage() => problems.push(error),
            read => {
                read?;
                problems.extend(cut_off(input, fragment));
            }
        }
    }
    for track in tracks {
        track.begin_with_used();
    }
    Ok(problems)
}

/// What to report of a file that ends inside of a description without breaking a list in it.
pub(super) fn cut_off(input: &Input<'_>, fragment: &BoxPlace) -> Option<Error> {
    let message = "the description of a fragment is cut off";
    (fragment.missing > 0).then(|| Error::truncated(message, input.size()))
}

/// What the description of the file tells about the samples of all fragments.
pub(super) fn defaults_of(input: &mut Input<'_>, movie: &Range<u64>) -> Result<Vec<Defaults>> {
    let mut defaults = Vec::new();
    if let Some(extends) = boxes::find(input, movie, &[*b"mvex"])? {
        for part in boxes::all(input, extends.body)? {
            if part.kind == *b"trex" {
                let mut fields = part.read(input, "the defaults of fragments")?;
                fields.bytes(FULL_BOX_BYTES)?;
                let track = fields.u32()?;
                defaults.push(Defaults {
                    track,
                    description: fields.u32()?,
                    duration: fields.u32()?,
                    bytes: fields.u32()?,
                });
            }
        }
    }
    Ok(defaults)
}

/// Adds the samples of a fragment to the tables of the tracks with these numbers.
pub(super) fn read_one(
    input: &mut Input<'_>,
    fragment: &BoxPlace,
    defaults: &[Defaults],
    tables: &mut [(u32, &mut SampleTable)],
) -> Result<()> {
    for part in boxes::all(input, fragment.body.clone())? {
        if part.kind == *b"traf" {
            read_track_fragment(input, fragment, &part.body, defaults, tables)?;
        }
    }
    Ok(())
}

fn read_track_fragment(
    input: &mut Input<'_>,
    fragment: &BoxPlace,
    place: &Range<u64>,
    defaults: &[Defaults],
    tables: &mut [(u32, &mut SampleTable)],
) -> Result<()> {
    let parts = boxes::all(input, place.clone())?;
    let Some(header) = parts.iter().find(|part| part.kind == *b"tfhd") else {
        return Ok(());
    };
    let mut fields = header.read(input, "the header of a fragment")?;
    let flags = fields.u32()?;
    let number = fields.u32()?;
    let Some((_, table)) = tables.iter_mut().find(|(track, _)| *track == number) else {
        return Ok(());
    };
    let mut defaults = defaults
        .iter()
        .find(|defaults| defaults.track == number)
        .copied()
        .unwrap_or_default();
    let base = if flags & 1 != 0 {
        // Most programs count from the fragment, so one that is where it tells was not moved.
        let told = fields.u64()?;
        let moved = if told == fragment.start { 0 } else { fragment.moved };
        told.saturating_add_signed(moved)
    } else {
        fragment.start
    };
    if flags & 2 != 0 {
        defaults.description = fields.u32()?;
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
                table.go_to_time(i64::try_from(time).unwrap_or(i64::MAX));
            }
            b"trun" => next = read_run(input, part, (base, next), defaults, table)?,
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
    table: &mut SampleTable,
) -> Result<u64> {
    let (size, is_endless) = (input.size(), input.is_endless());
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
    if is_endless && entry_bytes == 0 && u64::from(count) > MOST_IN_STREAM {
        return Err(Error::unsupported(
            "so long fragments of MP4 from a stream whose end is not known",
        ));
    }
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
    let description = table.description_of(defaults.description)?;
    table.add_fragment((start, description), samples, &cancel)
}
