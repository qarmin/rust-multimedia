//! Copies the good frames of files that are nothing but frames which stand alone, AC-3, E-AC-3 and SBC, and puts silent ones between them.

use super::{Change, ChangeKind, Changes, RepairOptions, run::Run};
use crate::{
    codecs::{self, Decoder},
    containers::{
        Demuxer,
        framed::{FramedDemuxer, Syntax},
    },
    error::{Error, ErrorKind, Result},
    input::Input,
    media::Track,
    output::Output,
    samples::{AudioBuffer, time_to_samples},
};

/// Makes a silent frame like another one.
type Imitate = fn(&[u8]) -> Option<Vec<u8>>;

#[cfg(feature = "ac3")]
pub(super) fn write_ac3(
    input: Input<'_>,
    start: u64,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let demuxer = crate::containers::ac3::open_ac3(input, start)?;
    write(demuxer, codecs::ac3::rewrite::silent_packet, out, options, changes)
}

#[cfg(feature = "sbc")]
pub(super) fn write_sbc(
    input: Input<'_>,
    start: u64,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let demuxer = crate::containers::sbc::open_sbc(input, start)?;
    write(demuxer, codecs::sbc::header::silent_frame, out, options, changes)
}

/// A silent frame and its samples of one channel.
#[derive(Clone)]
struct Silent {
    data: Vec<u8>,
    samples: i64,
    sample_rate: u32,
}

struct Rebuilder<'w, 'o> {
    out: Output<'w>,
    options: &'o RepairOptions,
    changes: &'o mut Changes,
    track: Track,
    decoder: Box<dyn Decoder>,
    imitate: Imitate,
    /// A silent packet like the last good one.
    silent: Option<Silent>,
    has_good: bool,
    run: Run,
    /// In ticks.
    silence_left: i64,
}

fn write<S: Syntax>(
    mut demuxer: FramedDemuxer<'_, S>,
    imitate: Imitate,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let track = demuxer.track().clone();
    let limit = time_to_samples(options.control.limits.max_silence, track.sample_rate);
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let rebuilder = Rebuilder {
        out,
        options,
        changes,
        decoder: codecs::open(&track, &options.control)?,
        imitate,
        silent: None,
        has_good: false,
        run: Run::default(),
        silence_left: track.time_base.ticks_of_samples(limit, track.sample_rate),
        track,
    };
    let (mut out, end) = rebuilder.copy_frames(&mut demuxer)?;
    let size = demuxer.source_size();
    out.copy(demuxer.input(), end..size)?;
    out.flush()
}

impl<'w> Rebuilder<'w, '_> {
    /// Also returns the place where the frames end in the old file.
    fn copy_frames<S: Syntax>(mut self, demuxer: &mut FramedDemuxer<'_, S>) -> Result<(Output<'w>, u64)> {
        let size = demuxer.source_size();
        let mut samples = AudioBuffer::default();
        let mut foreign = None;
        let mut expected = demuxer.next_time();
        loop {
            let packet = match demuxer.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(error) if error.is_damage() => {
                    foreign = foreign.or(error.offset());
                    self.decoder.reset();
                    continue;
                }
                Err(error) => return Err(error),
            };
            self.options.control.report(packet.offset, size);
            let time = packet.time.unwrap_or_default();
            let duration = packet.duration.unwrap_or_default().cast_signed();
            if let Some(track) = &packet.new_track {
                self.end_run(false)?;
                self.track = (**track).clone();
            }
            if let Some(foreign) = foreign.take() {
                self.run.add(foreign, expected, time.saturating_sub(expected), &[]);
            }
            expected = time.saturating_add(duration);
            match self.decoder.decode(&packet, &mut samples) {
                Ok(()) => {
                    let is_first = !std::mem::replace(&mut self.has_good, true);
                    let silent = self.silent_like(&packet.data, duration);
                    if is_first {
                        self.silent.clone_from(&silent);
                    }
                    self.end_run(is_first && self.options.trim_start)?;
                    // A frame may be too short for a silent one, then an older one has to do.
                    if silent.is_some() {
                        self.silent = silent;
                    }
                    self.out.write(&packet.data)?;
                }
                Err(error) if error.is_damage() => self.run.add(packet.offset, time, duration, &packet.data),
                Err(error) => return Err(error),
            }
        }
        if !self.has_good {
            return Err(Error::new(ErrorKind::Damaged, "no frame of the file is whole"));
        }
        self.end_run(self.options.trim_end)?;
        if foreign.is_some() {
            self.changes.push(Change::new(ChangeKind::ForeignBytesRemoved, foreign));
        }
        Ok((self.out, demuxer.end()))
    }

    /// `duration` is that of the packet in ticks, which the silent one has as well.
    fn silent_like(&self, packet: &[u8], duration: i64) -> Option<Silent> {
        let sample_rate = self.track.sample_rate;
        Some(Silent {
            data: (self.imitate)(packet)?,
            samples: self.track.time_base.to_samples(duration, sample_rate).max(1),
            sample_rate,
        })
    }

    /// Writes what takes the place of damaged frames.
    fn end_run(&mut self, is_dropped: bool) -> Result<()> {
        let run = std::mem::take(&mut self.run);
        if run.is_empty() {
            return Ok(());
        }
        let silent = self.silent.as_ref();
        let kind = match run.fate(self.options.damaged_sound, self.silence_left) {
            _ if is_dropped => ChangeKind::Removed,
            ChangeKind::Silenced if silent.is_none() => ChangeKind::Removed,
            kind => kind,
        };
        self.changes.push(run.change(kind, &self.track));
        match (kind, silent) {
            (ChangeKind::Kept, _) => self.out.write(&run.data),
            (ChangeKind::Silenced, Some(silent)) => {
                self.silence_left -= run.duration;
                let samples = self.track.time_base.to_samples(run.duration, silent.sample_rate);
                for _ in 0..samples / silent.samples {
                    self.out.write(&silent.data)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}
