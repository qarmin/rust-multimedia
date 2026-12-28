//! Fills up what is missing inside of WAV with ADPCM, so that all blocks lie where the headers say again.

use super::{Change, ChangeKind, Changes, DamagedSound, RepairOptions};
use crate::{
    containers::wav::gap::find_gap,
    error::Result,
    input::Input,
    output::Output,
    samples::{samples_to_time, time_to_samples},
};

/// Returns `false` before anything is written when this is not what the file or its owner needs.
pub(super) fn write_if_found(
    input: &mut Input<'_>,
    start: u64,
    out: &mut Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<bool> {
    const PIECE: [u8; 1 << 12] = [0; 1 << 12];
    if options.damaged_sound == DamagedSound::Remove || options.trim_start || options.trim_end {
        return Ok(false);
    }
    let Some(gap) = find_gap(input, start)? else {
        return Ok(false);
    };
    let rate = gap.sample_rate;
    if gap.samples > time_to_samples(options.control.limits.max_silence, rate) {
        return Ok(false);
    }
    out.copy(input, start..gap.start)?;
    // Zeros are a silent block in both kinds of ADPCM.
    let mut left = gap.bytes;
    while left > 0 {
        let len = left.min(PIECE.len() as u64);
        out.write(PIECE.get(..len as usize).unwrap_or_default())?;
        left -= len;
    }
    let size = input.size();
    out.copy(input, gap.end..size)?;
    out.flush()?;
    changes.push(Change {
        time: Some(samples_to_time(gap.time, rate)),
        duration: Some(samples_to_time(gap.samples, rate)),
        ..Change::new(ChangeKind::Silenced, Some(gap.start))
    });
    Ok(true)
}
