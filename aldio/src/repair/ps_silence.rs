//! Looks for the frames of a program stream that were lost between good ones, and puts silence of the same length in their place, so that sound and pictures stay together.

use std::ops::Range;

use super::{Change, ChangeKind, Changes, RepairOptions, filler::filler_of, run::Run};
use crate::{
    codecs,
    containers::{
        mpeg_ps::{Edit, PsFile, Repairable},
        pieces::{Kind, open_stream},
    },
    error::{ErrorKind, Result},
    input::Input,
    media::{Codec, Track},
    samples::{AudioBuffer, samples_to_time, time_to_samples},
};

/// A part of a stream without good frames.
struct Gap {
    part: Range<u64>,
    silent_frame: Vec<u8>,
    frames: i64,
    /// Of a frame.
    duration: i64,
    /// Of the first lost frame.
    time: i64,
    /// Where the frame in front of the gap begins.
    last_frame: u64,
}

impl Gap {
    /// With the frame in front of it.
    fn widened(self) -> Self {
        Self {
            part: self.last_frame..self.part.end,
            frames: self.frames + 1,
            time: self.time - self.duration,
            ..self
        }
    }

    fn change(&self, track: &Track) -> Change {
        let mut run = Run::default();
        run.add(self.part.start, self.time, self.frames * self.duration, &[]);
        run.change(ChangeKind::Silenced, track)
    }
}

/// The end of the last good frame.
struct Reached {
    start: u64,
    place: u64,
    time: i64,
}

/// What has to be changed in the file. Empty when no frames were lost, or none can be replaced.
pub(super) fn fill_gaps(
    input: &mut Input<'_>,
    file: &Repairable,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<Vec<Edit>> {
    let mut edits = Vec::new();
    for stream in &file.framed {
        let place_in_file = stream.places();
        let Some((track, gaps)) = gaps_of(input, stream, options)? else {
            continue;
        };
        for mut gap in gaps {
            let mut new = fill(input, stream, &gap)?;
            if new.is_none() {
                // Without a checksum the start of a frame and the end of another one, between which the others were lost, look like a good frame.
                gap = gap.widened();
                new = fill(input, stream, &gap)?;
            }
            if let Some(new) = new {
                edits.extend(new);
                let change = gap.change(&track);
                changes.push(Change {
                    offset: change.offset.map(&place_in_file),
                    ..change
                });
            }
        }
    }
    for stream in &file.pcm {
        let rate = stream.sample_rate;
        let limit = time_to_samples(options.control.limits.max_silence, rate);
        for filled in file.fill_pcm(input, stream, limit)? {
            edits.extend(filled.edits);
            changes.push(Change {
                time: Some(samples_to_time(filled.samples.start, rate)),
                duration: Some(samples_to_time(filled.samples.end - filled.samples.start, rate)),
                ..Change::new(ChangeKind::Silenced, Some(filled.place))
            });
        }
    }
    Ok(edits)
}

fn fill(input: &mut Input<'_>, stream: &PsFile, gap: &Gap) -> Result<Option<Vec<Edit>>> {
    let frames = gap.silent_frame.repeat(usize::try_from(gap.frames).unwrap_or(0));
    stream.fill(input, gap.part.clone(), &frames, gap.silent_frame.len())
}

fn gaps_of(input: &mut Input<'_>, stream: &PsFile, options: &RepairOptions) -> Result<Option<(Track, Vec<Gap>)>> {
    let mut gaps = Vec::new();
    if !matches!(stream.codec(), Kind::Mpeg | Kind::Ac3) {
        return Ok(None);
    }
    let mut demuxer = match open_stream(stream.codec(), stream.sound(input.lend())) {
        Ok(demuxer) => demuxer,
        Err(error) if error.is_damage() || error.kind() == ErrorKind::Unsupported => return Ok(None),
        Err(error) => return Err(error),
    };
    // Frames of layer III borrow bytes from those in front of them, which are lost.
    let track = demuxer.tracks().first().filter(|track| track.codec != Codec::Mp3);
    let Some(track) = track.cloned() else {
        return Ok(None);
    };
    let Some(mut filler) = filler_of(&track) else {
        return Ok(None);
    };
    let mut decoder = codecs::open(&track, &options.control)?;
    let limit = time_to_samples(options.control.limits.max_silence, track.sample_rate);
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut silence_left = track.time_base.ticks_of_samples(limit, track.sample_rate);
    let mut samples = AudioBuffer::default();
    let mut last: Option<Reached> = None;
    let size = demuxer.source_size();
    loop {
        let packet = match demuxer.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => return Ok(Some((track, gaps))),
            Err(error) if error.is_damage() => continue,
            Err(error) => return Err(error),
        };
        options.control.report(packet.offset, size);
        match decoder.decode(&packet, &mut samples) {
            Ok(()) => {}
            Err(error) if error.is_damage() => continue,
            Err(error) => return Err(error),
        }
        let time = packet.time.unwrap_or_default();
        let duration = packet.duration.unwrap_or_default().max(1).cast_signed();
        let behind = last.replace(Reached {
            start: packet.offset,
            place: packet.offset + packet.data.len() as u64,
            time: time + duration,
        });
        if let Some(last) = behind.filter(|last| packet.offset > last.place || time > last.time)
            && let Some(silent_frame) = filler.silence(u32::try_from(duration).unwrap_or(0))
            && !silent_frame.is_empty()
        {
            let part = last.place..packet.offset.max(last.place);
            let least = (part.end - part.start).div_ceil(silent_frame.len() as u64);
            let lost = (time.saturating_sub(last.time).max(0) + duration / 2) / duration;
            let frames = lost.max(least.cast_signed());
            let length = frames.saturating_mul(duration);
            if frames > 0 && length <= silence_left {
                silence_left -= length;
                gaps.push(Gap {
                    part,
                    silent_frame,
                    frames,
                    duration,
                    time: last.time,
                    last_frame: last.start,
                });
            }
        }
        filler.went_on(&packet.data);
    }
}
