//! Opus, PCM and AAC in LATM inside of MPEG-TS: good packets get new headers, and silent ones take the place of lost and damaged ones.

use super::{
    ChangeKind, Changes, DamagedSound, RepairOptions,
    filler::{Filler, filler_of},
    run::Run,
};
use crate::{
    codecs,
    containers::{
        mpeg_ts::Framing,
        pieces::{Kind, open_stream},
    },
    error::{Error, ErrorKind, Result},
    input::Input,
    media::{Codec, Track},
    output::Output,
    samples::{AudioBuffer, time_to_samples},
};

struct Rebuilder<'w, 'o> {
    out: Output<'w>,
    framing: Framing,
    options: &'o RepairOptions,
    changes: &'o mut Changes,
    track: Track,
    filler: Option<Box<dyn Filler>>,
    has_sound: bool,
    /// The last good packet of AAC describes high frequencies, whose levels the next one may build on.
    has_high_bands: bool,
    /// Ticks of a good packet.
    usual: i64,
    run: Run,
    /// Packets that were not lost but damaged, with their ticks.
    damaged: Vec<(Vec<u8>, i64)>,
    /// Of the next packet in the new file, in ticks. What lies in front of 0 is not to be played.
    time: i64,
    silence_left: i64,
}

/// `sound` is what the units hold.
pub(super) fn write(
    sound: Input<'_>,
    kind: Kind,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    const CORE_SAMPLES: usize = 1024;
    let mut demuxer = open_stream(kind, sound)?;
    let track = demuxer.tracks().first().cloned();
    let track = track.ok_or_else(|| Error::new(ErrorKind::Damaged, "the file has no sound"))?;
    let mut decoder = codecs::open(&track, &options.control)?;
    let limit = time_to_samples(options.control.limits.max_silence, track.sample_rate);
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut rebuilder = Rebuilder {
        out,
        framing: Framing::new(kind, &track)?,
        options,
        changes,
        filler: filler_of(&track),
        has_sound: false,
        has_high_bands: false,
        usual: 0,
        run: Run::default(),
        damaged: Vec::new(),
        time: 0,
        silence_left: track.time_base.ticks_of_samples(limit, track.sample_rate),
        track,
    };
    let size = demuxer.source_size();
    let mut samples = AudioBuffer::default();
    let mut expected: Option<i64> = None;
    // Packets that could not be taken out of their frames since the last one, and the place of the last of them.
    let mut broken = (None, 0);
    loop {
        let packet = match demuxer.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            // The time of the next one tells what is missing.
            Err(error) if error.is_damage() => {
                broken = (error.offset().or(broken.0), broken.1 + 1);
                continue;
            }
            Err(error) => return Err(error),
        };
        options.control.report(packet.offset, size);
        broken = (None, 0);
        let time = packet.time.unwrap_or_default();
        let duration = packet.duration.unwrap_or_default().cast_signed();
        let missing = time - expected.unwrap_or(time);
        if expected.is_none() {
            rebuilder.time = time;
        }
        if missing > 0 {
            rebuilder.run.add(packet.offset, time - missing, missing, &[]);
            decoder.reset();
        }
        expected = Some(time + duration);
        match decoder.decode(&packet, &mut samples) {
            Ok(()) => {
                rebuilder.has_high_bands = rebuilder.track.codec == Codec::Aac && samples.len() > CORE_SAMPLES;
                rebuilder.take(&packet.data, duration, packet.trim.end)?;
            }
            Err(error) if error.is_damage() => {
                rebuilder.run.add(packet.offset, time, duration, &[]);
                rebuilder.damaged.push((packet.data.into_owned(), duration));
            }
            Err(error) => return Err(error),
        }
    }
    if !rebuilder.has_sound {
        return Err(Error::new(ErrorKind::Damaged, "no packet of the sound is whole"));
    }
    if let ((Some(offset), count), Some(expected)) = (broken, expected) {
        rebuilder.run.add(offset, expected, rebuilder.usual * count, &[]);
    }
    rebuilder.end_run(options.trim_end, false)?;
    rebuilder.out.flush()
}

impl Rebuilder<'_, '_> {
    /// A good packet.
    fn take(&mut self, packet: &[u8], duration: i64, hidden_at_end: u32) -> Result<()> {
        if let Some(filler) = &mut self.filler
            && !self.has_sound
            && !self.run.is_empty()
        {
            filler.imitate(packet);
            self.usual = duration;
        }
        self.end_run(!self.has_sound && self.options.trim_start, true)?;
        self.has_sound = true;
        self.usual = duration;
        self.write_packet(packet, duration, hidden_at_end)?;
        if let Some(filler) = &mut self.filler {
            filler.went_on(packet);
        }
        Ok(())
    }

    fn write_packet(&mut self, packet: &[u8], duration: i64, hidden_at_end: u32) -> Result<()> {
        let hidden = (-self.time).clamp(0, duration.max(0)) as u32;
        self.time += duration;
        self.out.write(&self.framing.frame(packet, (hidden, hidden_at_end))?)
    }

    /// Writes what takes the place of lost and damaged packets.
    fn end_run(&mut self, is_dropped: bool, has_next: bool) -> Result<()> {
        let run = std::mem::take(&mut self.run);
        let damaged = std::mem::take(&mut self.damaged);
        if run.is_empty() {
            return Ok(());
        }
        let wanted = if is_dropped {
            DamagedSound::Remove
        } else {
            self.options.damaged_sound
        };
        let kind = match run.fate(wanted, self.silence_left) {
            // Nothing is there that could be kept.
            ChangeKind::Kept if damaged.is_empty() => ChangeKind::Silenced,
            kind => kind,
        };
        self.changes.push(run.change(kind, &self.track));
        match kind {
            ChangeKind::Removed if has_next && self.has_sound && self.has_high_bands => {
                self.write_silence(self.usual, has_next)
            }
            ChangeKind::Removed => Ok(()),
            ChangeKind::Kept => damaged
                .iter()
                .try_for_each(|(packet, duration)| self.write_packet(packet, *duration, 0)),
            _ => {
                self.silence_left -= run.duration;
                self.write_silence(run.duration, has_next)
            }
        }
    }

    fn write_silence(&mut self, ticks: i64, has_next: bool) -> Result<()> {
        let Some(mut filler) = self.filler.take() else {
            return Ok(());
        };
        let step = self.usual;
        let mut left = ticks;
        while step > 0 && left > step / 2 {
            left -= step;
            filler.expect_good(has_next && left <= step / 2);
            let Some(silence) = filler.silence(u32::try_from(step).unwrap_or(0)) else {
                break;
            };
            self.write_packet(&silence, step, 0)?;
        }
        self.filler = Some(filler);
        Ok(())
    }
}
