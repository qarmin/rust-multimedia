//! Copies the good frames of AAC and puts silent ones between them.

use std::borrow::Cow;

use super::{Change, ChangeKind, Changes, RepairOptions, run::Run};
use crate::{
    codecs::{
        Decoder,
        aac::{AacDecoder, Ending, adts::AdtsHeader, rewrite::with_program, start_of_adts},
    },
    containers::{
        Demuxer,
        adts::{AdtsDemuxer, open_adts},
    },
    error::{Error, ErrorKind, Result},
    input::Input,
    media::{Packet, Track, Trim},
    output::Output,
    samples::{AudioBuffer, time_to_samples},
};

struct Rebuilder<'w, 'o> {
    out: Output<'w>,
    options: &'o RepairOptions,
    changes: &'o mut Changes,
    track: Track,
    decoder: AacDecoder,
    /// Silent frames like the last good one, for places in front of another silent one and of a good one.
    silent: Option<[Vec<u8>; 2]>,
    run: Run,
    /// Nothing is in the new file yet.
    is_empty: bool,
    /// In ticks.
    silence_left: i64,
}

pub(super) fn write(
    input: Input<'_>,
    start: u64,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let mut demuxer = open_adts(input, start)?;
    let track = demuxer.track().clone();
    let limit = time_to_samples(options.control.limits.max_silence, track.sample_rate);
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let rebuilder = Rebuilder {
        out,
        options,
        changes,
        decoder: AacDecoder::new(&track)?,
        silent: None,
        run: Run::default(),
        is_empty: true,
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
    fn copy_frames(mut self, demuxer: &mut AdtsDemuxer<'_>) -> Result<(Output<'w>, u64)> {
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
                self.decoder = AacDecoder::new(track)?;
            }
            if let Some(foreign) = foreign.take() {
                self.run.add(foreign, expected, time.saturating_sub(expected), &[]);
            }
            expected = time.saturating_add(duration);
            // The first frame may have lost the list of the channels.
            if self.track.codec_config.is_empty()
                && let Some((_, start)) = start_of_adts(&packet.data)
            {
                self.track.codec_config = start.to_vec();
            }
            match self.decoder.verify(&packet, &mut samples) {
                Ok(()) => {
                    let is_first = self.silent.is_none();
                    let silent = [Ending::Quiet, Ending::Remembered]
                        .map(|ending| self.decoder.silent_adts(&packet.data, ending).unwrap_or_default());
                    if is_first {
                        self.silent = Some(silent.clone());
                    }
                    self.end_run(is_first && (self.options.trim_start || !self.can_begin_silent()?))?;
                    self.silent = Some(silent);
                    self.write_frame(&packet.data)?;
                }
                Err(error) if error.is_damage() => self.run.add(packet.offset, time, duration, &packet.data),
                Err(error) => return Err(error),
            }
        }
        if self.silent.is_none() {
            return Err(Error::new(ErrorKind::Damaged, "no frame of the file is whole"));
        }
        self.end_run(self.options.trim_end)?;
        if foreign.is_some() {
            self.changes.push(Change::new(ChangeKind::ForeignBytesRemoved, foreign));
        }
        Ok((self.out, demuxer.end()))
    }

    /// Whether a player that has seen nothing yet learns from a silent frame what the sound is like.
    fn can_begin_silent(&self) -> Result<bool> {
        let Some([silent, _]) = &self.silent else {
            return Ok(false);
        };
        if self.decoder.has_high_bands() {
            // A silent frame says nothing about them, and many players believe the first frame.
            return Ok(false);
        }
        let first = with_program(silent, &self.track.codec_config);
        let packet = Packet {
            track: self.track.id,
            offset: 0,
            time: None,
            duration: None,
            trim: Trim::default(),
            new_track: None,
            data: Cow::Borrowed(first.as_deref().unwrap_or(silent)),
        };
        let mut decoder = AacDecoder::new(&self.track)?;
        Ok(decoder.verify(&packet, &mut AudioBuffer::default()).is_ok())
    }

    /// The first frame of a file may have to list the channels.
    fn write_frame(&mut self, frame: &[u8]) -> Result<()> {
        let is_first = std::mem::take(&mut self.is_empty);
        let changed = is_first.then(|| with_program(frame, &self.track.codec_config));
        self.out.write(changed.flatten().as_deref().unwrap_or(frame))
    }

    /// Writes what takes the place of damaged frames.
    fn end_run(&mut self, is_dropped: bool) -> Result<()> {
        let run = std::mem::take(&mut self.run);
        if run.is_empty() {
            return Ok(());
        }
        let kind = if is_dropped {
            ChangeKind::Removed
        } else {
            run.fate(self.options.damaged_sound, self.silence_left)
        };
        self.changes.push(run.change(kind, &self.track));
        let duration = run.duration;
        let (base, rate) = (self.track.time_base, self.track.sample_rate);
        match kind {
            ChangeKind::Kept => {
                self.is_empty = false;
                self.out.write(&run.data)
            }
            ChangeKind::Silenced => {
                self.silence_left -= duration;
                let [quiet, last] = self.silent.clone().unwrap_or_default();
                // The rate of the track may be twice the one of the frames.
                let rate = AdtsHeader::parse(&last).map_or(rate, AdtsHeader::sample_rate);
                let frames = base.to_samples(duration, rate) / i64::from(AdtsHeader::BLOCK_SAMPLES);
                for left in (0..frames).rev() {
                    self.write_frame(if left == 0 { &last } else { &quiet })?;
                }
                Ok(())
            }
            // The next frames refer to the lost ones. A silent one repeats their last levels.
            _ if !is_dropped && self.decoder.has_high_bands() => {
                let [_, last] = self.silent.clone().unwrap_or_default();
                self.write_frame(&last)
            }
            _ => Ok(()),
        }
    }
}
