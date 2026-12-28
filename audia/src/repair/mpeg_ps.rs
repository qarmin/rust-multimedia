//! MPEG program streams. Silence of the same length goes into damaged frames where they lie; when that is not enough, a file with nothing but sound gets new packs, and of all others the whole packs and packets are copied.

use std::ops::Range;

use super::{
    Change, ChangeKind, Changes, DamagedSound, RepairOptions,
    framed::write_frames,
    in_place::{self, Parts},
    ps_silence::fill_gaps,
};
use crate::{
    containers::{
        ContainerFormat,
        mpeg_ps::{Chosen, PcmStream, PsFile, PsWriter, Repairable},
    },
    error::Result,
    input::Input,
    output::Output,
    samples::samples_to_time,
};

pub(super) fn write(
    mut input: Input<'_>,
    start: u64,
    mut out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let format = ContainerFormat::MpegPs;
    let file = Repairable::read(&mut input, start)?;
    let has_wrong_structure = file.has_wrong_structure;
    match file.only {
        Some(Chosen::Frames(file)) => {
            let first = options.pass(&mut input, 0, 2);
            if in_place::write_if_enough(format, &mut input, start, &mut out, &first, changes)? {
                return Ok(());
            }
            let options = options.pass(&mut input, 1, 2);
            write_packs(&file, input, out, &options, changes)
        }
        None if options.damaged_sound == DamagedSound::Silence => {
            let first = options.pass(&mut input, 0, 2);
            let mut of_sound = Changes::default();
            let edits = fill_gaps(&mut input, &file, &first, &mut of_sound)?;
            let options = options.pass(&mut input, 1, 2);
            if edits.is_empty() {
                return write_whole_packets(&file, input, start, out, &options, changes);
            }
            changes.append(of_sound);
            let foreign = file.copy_edited(&mut input, start, edits, &mut out)?;
            tell_removed(foreign, changes);
            Ok(())
        }
        _ if !has_wrong_structure => in_place::write((format, Parts::Joined), input, start, out, options, changes),
        Some(Chosen::Pcm(stream)) => write_pcm(stream, input, &mut out, options, changes),
        None => write_whole_packets(&file, input, start, out, options, changes),
    }
}

/// Damaged frames become silent where they are, broken packets only keep their sound.
fn write_whole_packets(
    file: &Repairable,
    input: Input<'_>,
    start: u64,
    mut out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let kind = (ContainerFormat::MpegPs, Parts::Joined);
    if !file.has_wrong_structure {
        return in_place::write(kind, input, start, out, options, changes);
    }
    let mut input = in_place::patched(kind, input, start, options, changes)?;
    tell_removed(file.copy_edited(&mut input, start, Vec::new(), &mut out)?, changes);
    Ok(())
}

fn tell_removed(foreign: &[Range<u64>], changes: &mut Changes) {
    for place in foreign {
        changes.push(Change::new(ChangeKind::ForeignBytesRemoved, Some(place.start)));
    }
}

fn write_pcm(
    stream: PcmStream,
    input: Input<'_>,
    out: &mut Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    changes.push(Change::new(ChangeKind::TablesRewritten, None));
    let is_removed = options.damaged_sound == DamagedSound::Remove;
    let kind = if is_removed {
        ChangeKind::Removed
    } else {
        ChangeKind::Silenced
    };
    let rate = stream.sample_rate;
    for (place, samples) in stream.gaps() {
        changes.push(Change {
            time: Some(samples_to_time(samples.start, rate)),
            duration: Some(samples_to_time(samples.end - samples.start, rate)),
            ..Change::new(kind, Some(place))
        });
    }
    let stream = if is_removed { stream.without_gaps() } else { stream };
    stream.write(input, 0..stream.samples(), out)
}

fn write_packs(
    file: &PsFile,
    input: Input<'_>,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    changes.push(Change::new(ChangeKind::TablesRewritten, None));
    let mut writer = PsWriter::new(out, file);
    let output = Output::new(&mut writer, options.control.cancel.clone());
    let mut of_sound = Changes::default();
    write_frames(file.codec(), file.sound(input), output, options, &mut of_sound)?;
    changes.append_moved(of_sound, file.places());
    writer.finish()
}
