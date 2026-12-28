//! Copies the good frames of files that are nothing but frames which stand alone, AC-3, E-AC-3, SBC and TrueHD, and puts silent ones between them.

use super::{Change, ChangeKind, Changes, DamagedSound, RepairOptions, gaps::lost_frames, run::Run};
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

/// What a codec can do with single frames.
struct Tools {
    /// Makes a silent frame like another one.
    imitate: fn(&[u8]) -> Option<Vec<u8>>,
    /// Samples of one channel in a silent frame that has fewer than the one it is like.
    silent_samples: fn(&[u8]) -> Option<i64>,
    /// Makes a frame with the good start of a damaged one. Also takes its samples of one channel and returns those of the start.
    save_start: fn(&[u8], i64) -> Option<(Vec<u8>, i64)>,
}

#[cfg(feature = "ac3")]
pub(super) fn write_ac3(
    input: Input<'_>,
    start: u64,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let demuxer = crate::containers::ac3::open_ac3(input, start)?;
    let tools = Tools {
        imitate: codecs::ac3::rewrite::silent_packet,
        silent_samples: |_| None,
        save_start: |frame, samples| {
            let (frame, share) = codecs::ac3::rewrite::with_good_start(frame)?;
            Some((frame, share.of_duration(samples)))
        },
    };
    write(demuxer, tools, out, options, changes)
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
    let tools = Tools {
        imitate: codecs::sbc::header::silent_frame,
        silent_samples: |_| None,
        save_start: |_, _| None,
    };
    write(demuxer, tools, out, options, changes)
}

#[cfg(feature = "truehd")]
pub(super) fn write_truehd(
    input: Input<'_>,
    start: u64,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let demuxer = crate::containers::truehd::open_truehd(input, start)?;
    let tools = Tools {
        imitate: codecs::truehd::rewrite::silent_unit,
        silent_samples: codecs::truehd::rewrite::unit_samples_of,
        save_start: codecs::truehd::rewrite::with_good_start,
    };
    write(demuxer, tools, out, options, changes)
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
    tools: Tools,
    /// A silent packet like the last good one.
    silent: Option<Silent>,
    has_good: bool,
    run: Run,
    /// In ticks.
    silence_left: i64,
    /// Frames lost in each gap, the next one last. Empty when only the gaps themselves tell it.
    lost: Vec<u64>,
}

fn write<S: Syntax>(
    mut demuxer: FramedDemuxer<'_, S>,
    tools: Tools,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let is_shorter = demuxer.input().missing_bytes > 0;
    let lost = if is_shorter {
        lost_frames(&mut demuxer, None)?
    } else {
        Vec::new()
    };
    let track = demuxer.track().clone();
    let limit = time_to_samples(options.control.limits.max_silence, track.sample_rate);
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let rebuilder = Rebuilder {
        out,
        options,
        changes,
        decoder: codecs::open(&track, &options.control)?,
        tools,
        silent: None,
        has_good: false,
        run: Run::default(),
        silence_left: track.time_base.ticks_of_samples(limit, track.sample_rate),
        track,
        lost,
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
                let lost = self.lost.pop().map_or(time.saturating_sub(expected), |frames| {
                    duration.saturating_mul(i64::try_from(frames).unwrap_or(i64::MAX))
                });
                self.run.add(foreign, expected, lost, &[]);
            }
            expected = time.saturating_add(duration);
            match self.decoder.verify(&packet, &mut samples) {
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
                Err(error) if error.is_damage() => {
                    let is_wanted = (self.has_good || !self.options.trim_start)
                        && self.options.damaged_sound == DamagedSound::Silence;
                    let (base, rate) = (self.track.time_base, self.track.sample_rate);
                    let saved = is_wanted
                        .then(|| (self.tools.save_start)(&packet.data, base.to_samples(duration, rate)))
                        .flatten()
                        .map(|(frame, kept)| (frame, base.ticks_of_samples(kept, rate)));
                    let Some((frame, kept)) = saved else {
                        self.run.add(packet.offset, time, duration, &packet.data);
                        continue;
                    };
                    if self.silent.is_none() {
                        self.silent = self.silent_like(&frame, duration);
                    }
                    self.end_run(false)?;
                    let mut lost = Run::default();
                    lost.add(packet.offset, time.saturating_add(kept), duration - kept, &[]);
                    self.changes.push(lost.change(ChangeKind::Silenced, &self.track));
                    self.out.write(&frame)?;
                }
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

    /// `duration` is that of the packet in ticks.
    fn silent_like(&self, packet: &[u8], duration: i64) -> Option<Silent> {
        let sample_rate = self.track.sample_rate;
        Some(Silent {
            data: (self.tools.imitate)(packet)?,
            samples: (self.tools.silent_samples)(packet)
                .unwrap_or_else(|| self.track.time_base.to_samples(duration, sample_rate))
                .max(1),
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
