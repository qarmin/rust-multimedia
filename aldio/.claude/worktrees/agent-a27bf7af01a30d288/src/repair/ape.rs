//! Copies the good frames of Monkey's Audio and puts silent ones in the place of the others.

use super::{Change, ChangeKind, Changes, DamagedSound, RepairOptions, run::Run};
use crate::{
    codecs::{self, ape::rewrite::silent_frame},
    containers::{
        Demuxer,
        ape::{ApeDemuxer, ApeWriter, Header},
    },
    error::{Error, ErrorKind, Result},
    input::Input,
    media::Track,
    output::Output,
    samples::{AudioBuffer, time_to_samples},
};

struct Rebuilder<'w, 'o> {
    writer: ApeWriter<'w>,
    header: Header,
    options: &'o RepairOptions,
    changes: &'o mut Changes,
    track: Track,
    run: Run,
    /// The frames of the run, `None` for one of which nothing is there, with their samples.
    lost: Vec<(Option<Vec<u8>>, u32)>,
    silence_left: i64,
    has_good_frame: bool,
    /// Whether a frame was whole that has the length in the header, or at least enough bytes for it.
    knows_length: bool,
}

/// Whether the new file has all samples of the old one, so that the kept header of the original still fits.
fn keeps_length(input: &mut Input<'_>, start: u64, options: &RepairOptions) -> Result<bool> {
    let demuxer = ApeDemuxer::open(input.lend(), start)?;
    let packets_end = demuxer.packets_end();
    let limit = time_to_samples(options.control.limits.max_silence, demuxer.header.sample_rate);
    Ok(options.damaged_sound != DamagedSound::Remove
        && !options.trim_start
        && !options.trim_end
        && packets_end == demuxer.header.samples()
        && packets_end < limit)
}

pub(super) fn write(
    mut input: Input<'_>,
    start: u64,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let keeps_length = keeps_length(&mut input, start, options)?;
    let mut demuxer = ApeDemuxer::open(input, start)?;
    let original_end = demuxer
        .original_end()?
        .filter(|_| keeps_length && demuxer.has_original_start());
    let header = demuxer.header.clone();
    let frames = demuxer.told_frames();
    let knows_length = demuxer.proves_frame_samples();
    let writer = ApeWriter::new(out, demuxer.input(), header.clone(), frames, original_end.is_some())?;
    let track = demuxer.tracks[0].clone();
    let limit = time_to_samples(options.control.limits.max_silence, track.sample_rate);
    let mut decoder = codecs::open(&track, &options.control)?;
    let mut rebuilder = Rebuilder {
        writer,
        header,
        options,
        changes,
        track,
        run: Run::default(),
        lost: Vec::new(),
        silence_left: i64::try_from(limit).unwrap_or(i64::MAX),
        has_good_frame: false,
        knows_length,
    };
    let (size, end) = (demuxer.source_size(), demuxer.end);
    let mut samples = AudioBuffer::default();
    // Up to where the old file is dealt with, in bytes and in samples.
    let (mut place, mut time) = (start, 0);
    while let Some(packet) = demuxer.next_packet()? {
        options.control.report(packet.offset, size);
        let packet_time = packet.time.unwrap_or_default();
        let duration = packet.duration.unwrap_or_default() as u32;
        while time < packet_time {
            let missing = rebuilder.header.frame_samples();
            rebuilder.lose(place, time, None, missing);
            time = time.saturating_add(missing.into());
        }
        place = packet.offset + packet.data.len() as u64;
        time = packet_time.saturating_add(duration.into());
        match decoder.decode(&packet, &mut samples) {
            Ok(()) => {
                rebuilder.end_run(!rebuilder.has_good_frame && options.trim_start)?;
                rebuilder.writer.write_frame(&packet.data, duration)?;
                rebuilder.has_good_frame = true;
                rebuilder.knows_length |= duration == rebuilder.header.frame_samples();
            }
            Err(error) if error.is_damage() => {
                let (offset, data) = (packet.offset, packet.data.into_owned());
                rebuilder.lose(offset, packet_time, Some(data), duration);
            }
            Err(error) => return Err(error),
        }
    }
    if !rebuilder.has_good_frame {
        return Err(Error::new(ErrorKind::Damaged, "no frame of the file is whole"));
    }
    rebuilder.end_run(options.trim_end)?;
    rebuilder.writer.finish(&original_end.unwrap_or_default())?;
    if rebuilder.changes.count() == 0 {
        rebuilder
            .changes
            .push(Change::new(ChangeKind::SizesCorrected, Some(start)));
    }
    let mut out = rebuilder.writer.out;
    out.copy(demuxer.input(), end..size)?;
    out.flush()
}

impl Rebuilder<'_, '_> {
    fn lose(&mut self, offset: u64, time: i64, frame: Option<Vec<u8>>, samples: u32) {
        self.run.add(offset, time, samples.into(), &[]);
        let frame = frame.filter(|_| self.options.damaged_sound == DamagedSound::Keep);
        self.lost.push((frame, samples));
    }

    /// Writes what takes the place of damaged frames.
    fn end_run(&mut self, is_dropped: bool) -> Result<()> {
        let run = std::mem::take(&mut self.run);
        let lost = std::mem::take(&mut self.lost);
        if run.is_empty() {
            return Ok(());
        }
        let kind = match run.fate(self.options.damaged_sound, self.silence_left) {
            _ if is_dropped => ChangeKind::Removed,
            ChangeKind::Silenced if !self.knows_length => ChangeKind::Removed,
            kind => kind,
        };
        self.changes.push(run.change(kind, &self.track));
        if kind == ChangeKind::Removed {
            return Ok(());
        }
        self.silence_left -= run.duration;
        for (frame, samples) in lost {
            let frame = match frame {
                Some(frame) => frame,
                None => self.silent_frame(samples)?,
            };
            self.writer.write_frame(&frame, samples)?;
        }
        Ok(())
    }

    fn silent_frame(&self, samples: u32) -> Result<Vec<u8>> {
        let header = &self.header;
        silent_frame(
            header.version,
            header.channels,
            header.bits,
            samples,
            &self.options.control.cancel,
        )
    }
}
