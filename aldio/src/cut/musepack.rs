//! Musepack. The description of version 8 tells how much of both ends is not to be played, so every sample can be a cut. Only its packets can be left out, and the last one loses the frames that nobody needs.

mod old;

use super::{Cut, CutOptions, starts_too_late};
use crate::{
    codecs::musepack::{
        header::{DELAY, FRAME_SAMPLES},
        rewrite::first_frames,
    },
    containers::{
        foreign_tags,
        musepack::{
            seek_table::SeekTable,
            stream::{END, Piece, SOUND, Stream8, packet_header},
        },
    },
    error::{Error, ErrorKind, Result},
    input::Input,
    output::Output,
    samples::time_to_samples,
};

/// Decoded samples in front of those that are played, besides the usual delay, until the filter has settled.
const SETTLING: u64 = 512 - DELAY;

pub(super) fn write(mut input: Input<'_>, start: u64, mut out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    if options.track.is_some_and(|track| track != 0) {
        return Err(Error::new(ErrorKind::InvalidRequest, "the file has no such track"));
    }
    let (size, end) = (input.size(), foreign_tags::trailing_start(&mut input)?.max(start));
    let Some(stream) = Stream8::read(&mut input, start, end)? else {
        return old::write(input, (start, end), out, options);
    };
    let header = stream.header;
    let samples = header
        .samples
        .ok_or_else(|| Error::unsupported("cutting Musepack that does not tell its length"))?;
    let played = samples.saturating_sub(header.silence);
    let rate = header.form.sample_rate;
    let wanted_start = time_to_samples(options.start, rate);
    let wanted_end = options.end.map_or(played, |end| time_to_samples(end, rate).min(played));
    if wanted_start >= wanted_end {
        return Err(starts_too_late());
    }

    let packet_samples = stream.packet_samples();
    let place = wanted_start + header.silence;
    let first = place.saturating_sub(SETTLING) / packet_samples;
    let silence = place - first * packet_samples;
    let samples = silence + (wanted_end - wanted_start);
    let decoded = samples + DELAY;
    let packets = decoded.div_ceil(packet_samples);
    let last_frames = (decoded - (packets - 1) * packet_samples).div_ceil(FRAME_SAMPLES);

    let magic = out.position()?;
    out.write(&stream.render_start(Some(samples), silence))?;
    for packet in &stream.front {
        out.copy(&mut input, packet.clone())?;
    }
    let mut table = SeekTable::begin(&mut out, magic, header.packet_frames)?;
    for index in first..first + packets {
        let piece = usize::try_from(index).ok().and_then(|index| stream.pieces.get(index));
        let range = match piece {
            Some(Piece::Sound(range)) => range.clone(),
            other => {
                let place = if let Some(&Piece::Gap(place)) = other {
                    place
                } else {
                    end
                };
                return Err(Error::damaged(
                    "sound is missing here, a repair can fill the gap",
                    place,
                ));
            }
        };
        table.add_packet(&mut out)?;
        if index + 1 == first + packets && last_frames < stream.frames_of(index) {
            let len = range.end - range.start;
            let limit = options.control.limits.max_packet_bytes;
            if len > limit as u64 {
                return Err(Error::limit("the size of a packet", limit).at_offset(range.start));
            }
            let data = input.take(range.start, len as usize, "a packet of Musepack")?;
            let data = first_frames(header.form, &data, last_frames, range.start, &options.control.cancel)?;
            out.write(&packet_header(SOUND, data.len() as u64))?;
            out.write(&data)?;
        } else {
            out.write(&packet_header(SOUND, range.end - range.start))?;
            out.copy(&mut input, range)?;
        }
    }
    table.finish(&mut out)?;
    out.write(&packet_header(END, 0))?;
    out.copy(&mut input, end..size)?;
    out.flush()?;
    Ok(Cut {
        sample_rate: rate,
        wanted_start,
        wanted_end,
        start: wanted_start,
        end: wanted_end,
        unsettled: 0,
        packets,
    })
}
