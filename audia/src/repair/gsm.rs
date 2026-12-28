//! Brings the frames of bare GSM 06.10 back into their places when bytes are missing between them.

use super::{Change, ChangeKind, Changes, DamagedSound, RepairOptions};
use crate::{
    codecs::gsm::rewrite::silence,
    containers::gsm::{
        PACKING, SAMPLE_RATE,
        shifted::{FRAME_BYTES, find_pieces},
    },
    error::Result,
    input::Input,
    output::Output,
    samples::samples_to_time,
};

/// Returns `false` before anything is written when all frames are where they should be, or when silence is not wanted.
pub(super) fn write_if_shifted(
    input: &mut Input<'_>,
    start: u64,
    out: &mut Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<bool> {
    if options.damaged_sound != DamagedSound::Silence || options.trim_start || options.trim_end {
        return Ok(false);
    }
    let Some(pieces) = find_pieces(input, start)? else {
        return Ok(false);
    };
    let time = |frames: u64| samples_to_time(frames.saturating_mul(PACKING.packet_samples().into()), SAMPLE_RATE);
    let mut written = 0;
    let mut end = start;
    for piece in pieces {
        end = piece.place.end;
        if piece.is_good {
            out.copy(input, piece.place)?;
        } else {
            if let Some(silence) = silence(PACKING, (piece.frames * FRAME_BYTES) as usize) {
                out.write(&silence)?;
            }
            changes.push(Change {
                time: Some(time(written)),
                duration: Some(time(piece.frames)),
                ..Change::new(ChangeKind::Silenced, Some(piece.place.start))
            });
        }
        written += piece.frames;
    }
    if end < input.size() {
        changes.push(Change {
            time: Some(time(written)),
            ..Change::new(ChangeKind::Removed, Some(end))
        });
    }
    out.flush()?;
    Ok(true)
}
