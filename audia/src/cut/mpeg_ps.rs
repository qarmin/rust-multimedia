//! MPEG program streams: the sound is cut like a bare file of its codec and gets packs of its own. PCM is cut at any sample, with more than 16 bits at every second one.

use super::{Cut, CutOptions, mpeg_ts::write_sound, starts_too_late};
use crate::{
    containers::mpeg_ps::{Chosen, PcmStream, PsFile, PsWriter},
    error::Result,
    input::Input,
    output::Output,
    samples::time_to_samples,
};

pub(super) fn write(mut input: Input<'_>, start: u64, out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    match Chosen::read(&mut input, start, options.track.unwrap_or(0))? {
        Chosen::Frames(file) => write_frames(&file, input, out, options),
        Chosen::Pcm(stream) => write_pcm(&stream, input, out, options),
    }
}

fn write_frames(file: &PsFile, input: Input<'_>, out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    let place = file.places();
    let mut writer = PsWriter::new(out, file);
    let output = Output::new(&mut writer, options.control.cancel.clone());
    let cut = write_sound(file.codec(), file.sound(input), output, options).map_err(|error| match error.offset() {
        Some(offset) => error.at_offset(place(offset)),
        None => error,
    })?;
    writer.finish()?;
    Ok(cut)
}

fn write_pcm(stream: &PcmStream, input: Input<'_>, mut out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    let (rate, all, group) = (stream.sample_rate, stream.samples(), stream.group());
    let wanted_start = time_to_samples(options.start, rate);
    let wanted_end = options.end.map_or(all, |end| time_to_samples(end, rate).min(all));
    if wanted_start >= wanted_end {
        return Err(starts_too_late());
    }
    let (start, end) = (wanted_start / group * group, wanted_end.next_multiple_of(group));
    stream.write(input, start..end, &mut out)?;
    Ok(Cut {
        sample_rate: rate,
        wanted_start,
        wanted_end,
        start,
        end,
        unsettled: 0,
        packets: end - start,
    })
}
