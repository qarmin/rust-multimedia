//! Musepack 7, whose header tells where the sound ends but not where it begins, so a cut starts with a frame. The levels of its first frames are written out, because they count from frames that are left out.

use super::SETTLING;
use crate::{
    codecs::musepack::{
        header::{DELAY, FRAME_SAMPLES},
        rewrite7::{Frames7, silent_frame},
    },
    containers::musepack::stream7::{FIRST_FRAME, LAST_SAMPLES_BITS, LENGTH_BITS, Stream7, Writer7},
    cut::{Cut, CutOptions, starts_too_late},
    error::{Error, Result},
    input::Input,
    output::Output,
    samples::time_to_samples,
};

/// `start` is the place of the magic, `end` that of tags behind the sound.
pub(super) fn write(
    mut input: Input<'_>,
    (start, end): (u64, u64),
    out: Output<'_>,
    options: &CutOptions,
) -> Result<Cut> {
    let mut stream = Stream7::read(&mut input, start, end)?;
    let header = stream.header;
    let mut frames = Frames7::new(&header)?;
    let (played, rate) = (header.samples(), header.form.sample_rate);
    let wanted_start = time_to_samples(options.start, rate);
    let wanted_end = options.end.map_or(played, |end| time_to_samples(end, rate).min(played));
    if wanted_start >= wanted_end {
        return Err(starts_too_late());
    }
    let first = wanted_start / FRAME_SAMPLES;
    let cut_start = first * FRAME_SAMPLES;
    let samples = wanted_end - cut_start;
    let packets = (samples + DELAY).div_ceil(FRAME_SAMPLES);

    let mut writer = Writer7::begin(out, &stream, packets, Some(samples))?;
    let mut position = FIRST_FRAME;
    for index in 0..first + packets {
        options.control.cancel.check_step(index as usize)?;
        if index == header.frames {
            position += LAST_SAMPLES_BITS;
            // Old programs may have left out the frame that only holds the end of the filters.
            if stream.is_at_fill(&mut input, position)? {
                let (data, bits) = silent_frame(header.form);
                writer.frame(&data, 0, bits)?;
                break;
            }
        }
        let Some(frame_end) = stream.end_of_frame(&mut input, position)? else {
            let place = stream.offset_of(position);
            return Err(Error::damaged(
                "sound is missing here, a repair can fill the gap",
                place,
            ));
        };
        let place = stream.offset_of(position);
        let (data, skip) = stream.data_at(&mut input, position)?;
        if index < first {
            frames.read(data, skip);
        } else {
            let rewritten = frames
                .rewrite(data, skip)
                .map_err(|fault| Error::damaged(fault, place))?;
            if let Some((data, bits)) = rewritten {
                writer.frame(&data, 0, bits)?;
            } else {
                let bits = (frame_end - position - LENGTH_BITS) as usize;
                let data = data
                    .get((skip as usize + LENGTH_BITS as usize) / 8..)
                    .unwrap_or_default();
                writer.frame(data, (skip + LENGTH_BITS as u32) % 8, bits)?;
            }
        }
        position = frame_end;
    }
    let mut out = writer.finish()?;
    let size = input.size();
    out.copy(&mut input, end..size)?;
    out.flush()?;
    Ok(Cut {
        sample_rate: rate,
        wanted_start,
        wanted_end,
        start: cut_start,
        end: wanted_end,
        unsettled: if first > 0 { SETTLING.min(samples) } else { 0 },
        packets,
    })
}
