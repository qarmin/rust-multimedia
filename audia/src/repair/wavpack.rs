//! Copies the good packets of `WavPack` and puts silent ones in the place of the others.

use std::{borrow::Cow, ops::Range};

use super::{Change, ChangeKind, Changes, DamagedSound, RepairOptions, run::Run};
use crate::{
    codecs::{
        self, Decoder,
        wavpack::{
            good_part::{good_part, part_of_cut},
            rewrite::{forget_original, silent_packet},
        },
    },
    containers::{
        Demuxer,
        wavpack::{WavPackFile, WavPackWriter},
    },
    error::{Error, ErrorKind, Result},
    input::Input,
    media::{Packet, Track, Trim},
    output::Output,
    samples::{AudioBuffer, time_to_samples},
};

/// What was in the place of silence.
struct Lost {
    /// `None` when there was nothing.
    packet: Option<Vec<u8>>,
    samples: u64,
}

struct Rebuilder<'w, 'o> {
    writer: WavPackWriter<'w>,
    options: &'o RepairOptions,
    changes: &'o mut Changes,
    track: Track,
    /// The last good packet.
    model: Option<Vec<u8>>,
    run: Run,
    lost: Vec<Lost>,
    silence_left: i64,
    /// Whether the new sound is another one, so that an MD5 of the old one is wrong.
    is_other_sound: bool,
}

pub(super) fn write(
    input: Input<'_>,
    start: u64,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let WavPackFile {
        mut demuxer,
        others,
        end,
        cut_packet,
    } = WavPackFile::open(input, start)?;
    let [track] = demuxer.tracks.clone();
    let limit = time_to_samples(options.control.limits.max_silence, track.sample_rate);
    let mut decoder = codecs::open(&track, &options.control)?;
    let mut rebuilder = Rebuilder {
        writer: WavPackWriter::new(out),
        options,
        changes,
        track,
        model: None,
        run: Run::default(),
        lost: Vec::new(),
        silence_left: i64::try_from(limit).unwrap_or(i64::MAX),
        is_other_sound: false,
    };
    let size = demuxer.source_size();
    let mut others = others.into_iter().peekable();
    let mut samples = AudioBuffer::default();
    // Up to where the old file is dealt with, in bytes and in samples.
    let (mut place, mut time) = (start, 0);
    while let Some(packet) = demuxer.next_packet()? {
        options.control.report(packet.offset, size);
        let (offset, packet_time) = (packet.offset, packet.time.unwrap_or_default());
        let duration = packet.duration.unwrap_or_default();
        let result = decoder.verify(&packet, &mut samples);
        let data = packet.data.into_owned();
        while let Some(other) = others.next_if(|other| other.start < offset) {
            rebuilder.copy_other(demuxer.input(), &other)?;
            place = other.end;
        }
        let missing = u64::try_from(packet_time - time).unwrap_or(0);
        if missing > 0 {
            rebuilder.lose(place, time, None, missing);
        } else if offset > place {
            rebuilder
                .changes
                .push(Change::new(ChangeKind::ForeignBytesRemoved, Some(place)));
        }
        place = offset + data.len() as u64;
        time = packet_time.saturating_add_unsigned(duration);
        match result {
            Ok(()) => {
                let is_first = rebuilder.model.is_none();
                rebuilder.end_run(&data, is_first && options.trim_start)?;
                rebuilder.writer.write_packet(data.clone(), duration as u32)?;
                rebuilder.model = Some(data);
            }
            Err(error) if error.is_damage() => {
                let part = good_part(&data).filter(|_| options.damaged_sound != DamagedSound::Keep);
                let part = part.filter(|(part, _)| decodes(&mut *decoder, part, offset, &mut samples));
                let good = part.as_ref().map_or(0, |&(_, count)| u64::from(count));
                if let Some((part, count)) = part {
                    let is_first = rebuilder.model.is_none();
                    rebuilder.end_run(&part, is_first && options.trim_start)?;
                    rebuilder.writer.write_packet(part.clone(), count)?;
                    rebuilder.model = Some(part);
                    rebuilder.is_other_sound = true;
                }
                if good == duration {
                    let base = rebuilder.track.time_base;
                    let time = base.to_time(packet_time, rebuilder.track.sample_rate);
                    rebuilder.changes.push(Change {
                        time: Some(time),
                        ..Change::new(ChangeKind::Kept, Some(offset))
                    });
                } else {
                    rebuilder.lose(
                        offset,
                        packet_time.saturating_add_unsigned(good),
                        Some(data),
                        duration - good,
                    );
                }
            }
            Err(error) => return Err(error),
        }
    }
    let Some(model) = rebuilder.model.take() else {
        return Err(Error::new(ErrorKind::Damaged, "no block of the file is whole"));
    };
    let last = match cut_packet {
        Some(offset) => {
            let len = usize::try_from(end - offset).unwrap_or(usize::MAX);
            let part = part_of_cut(demuxer.input().exactly(offset, len, "the last block")?);
            part.filter(|(part, _)| decodes(&mut *decoder, part, offset, &mut samples))
        }
        None => None,
    };
    rebuilder.end_run(&model, options.trim_end && last.is_none())?;
    for other in others {
        rebuilder.copy_other(demuxer.input(), &other)?;
        place = other.end;
    }
    let rest = if let Some((part, count)) = last {
        rebuilder.writer.write_packet(part, count)?;
        ChangeKind::SizesCorrected
    } else {
        ChangeKind::ForeignBytesRemoved
    };
    if end > place {
        rebuilder.changes.push(Change::new(rest, Some(place)));
    }
    rebuilder.writer.finish()?;
    if rebuilder.changes.count() == 0 {
        // Only the length in the first block was wrong.
        rebuilder
            .changes
            .push(Change::new(ChangeKind::SizesCorrected, Some(start)));
    }
    let mut out = rebuilder.writer.out;
    out.copy(demuxer.input(), end..size)?;
    out.flush()
}

const fn packet_at(offset: u64) -> Packet<'static> {
    Packet {
        track: 0,
        offset,
        time: None,
        duration: None,
        trim: Trim { start: 0, end: 0 },
        new_track: None,
        data: Cow::Borrowed(&[]),
    }
}

/// Whether the decoder agrees, because it looks at more than the sound.
fn decodes(decoder: &mut dyn Decoder, packet: &[u8], offset: u64, samples: &mut AudioBuffer) -> bool {
    let packet = Packet {
        data: packet.into(),
        ..packet_at(offset)
    };
    decoder.verify(&packet, samples).is_ok()
}

impl Rebuilder<'_, '_> {
    fn lose(&mut self, offset: u64, time: i64, packet: Option<Vec<u8>>, samples: u64) {
        self.run.add(offset, time, samples.cast_signed(), &[]);
        let packet = packet.filter(|_| self.options.damaged_sound == DamagedSound::Keep);
        self.lost.push(Lost { packet, samples });
    }

    /// A block with parts of the original file.
    fn copy_other(&mut self, input: &mut Input<'_>, place: &Range<u64>) -> Result<()> {
        let len = (place.end - place.start) as usize;
        let mut block = input.exactly(place.start, len, "a block")?.to_vec();
        if self.is_other_sound || !self.run.is_empty() {
            forget_original(&mut block);
        }
        self.writer.out.write(&block)
    }

    /// Writes what takes the place of damaged packets.
    fn end_run(&mut self, model: &[u8], is_dropped: bool) -> Result<()> {
        let run = std::mem::take(&mut self.run);
        let lost = std::mem::take(&mut self.lost);
        if run.is_empty() {
            return Ok(());
        }
        self.is_other_sound = true;
        let kind = match run.fate(self.options.damaged_sound, self.silence_left) {
            _ if is_dropped => ChangeKind::Removed,
            kind => kind,
        };
        self.changes.push(run.change(kind, &self.track));
        if kind == ChangeKind::Removed {
            return Ok(());
        }
        self.silence_left -= run.duration;
        for Lost { packet, samples } in lost {
            match packet {
                Some(packet) => self.writer.write_packet(packet, samples as u32)?,
                None => self.write_silence(model, samples)?,
            }
        }
        Ok(())
    }

    fn write_silence(&mut self, model: &[u8], mut samples: u64) -> Result<()> {
        /// Half of what a block may have at most.
        const MOST_SAMPLES: u64 = 1 << 16;
        while samples > 0 {
            let count = samples.min(MOST_SAMPLES) as u32;
            self.writer.write_packet(silent_packet(model, count), count)?;
            samples -= u64::from(count);
        }
        Ok(())
    }
}
