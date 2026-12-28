//! Copies the good packets of Musepack 8 and puts silent ones in the place of the others.

mod old;

use super::{Change, ChangeKind, Changes, DamagedSound, RepairOptions, run::Run};
use crate::{
    codecs::{self, Decoder, musepack::rewrite::silent_packet},
    containers::{
        foreign_tags,
        musepack::{
            seek_table::SeekTable,
            stream::{END, Piece, SOUND, Stream8, packet_header},
        },
    },
    error::{Error, ErrorKind, Result},
    input::Input,
    media::{Packet, Track, Trim},
    output::Output,
    samples::{AudioBuffer, time_to_samples},
};

/// A packet of the new file.
enum Part {
    Copied(std::ops::Range<u64>),
    Silent { frames: u64 },
}

struct Rebuilder<'o> {
    stream: &'o Stream8,
    options: &'o RepairOptions,
    changes: &'o mut Changes,
    track: Track,
    decoder: Box<dyn Decoder>,
    buffer: AudioBuffer,
    parts: Vec<Part>,
    run: Run,
    /// The packets of the run by their numbers, with what is there of them.
    lost: Vec<(u64, Option<std::ops::Range<u64>>)>,
    /// Number of the next packet in the old file.
    next: u64,
    silence_left: i64,
    has_good_packet: bool,
    /// Decoded samples that are left out, and how many of them were not played.
    removed: u64,
    removed_silence: u64,
}

impl Rebuilder<'_> {
    fn time_of(&self, index: u64) -> i64 {
        let start = index.saturating_mul(self.stream.packet_samples());
        i64::try_from(start)
            .unwrap_or(i64::MAX)
            .saturating_sub_unsigned(self.stream.lead())
    }

    fn samples_of(&self, index: u64) -> u64 {
        self.stream.frames_of(index) * crate::codecs::musepack::header::FRAME_SAMPLES
    }

    fn lose(&mut self, offset: u64, range: Option<std::ops::Range<u64>>) {
        let samples = i64::try_from(self.samples_of(self.next)).unwrap_or(i64::MAX);
        self.run.add(offset, self.time_of(self.next), samples, &[]);
        let range = range.filter(|_| self.options.damaged_sound == DamagedSound::Keep);
        self.lost.push((self.next, range));
        self.next += 1;
    }

    fn add(&mut self, input: &mut Input<'_>, range: std::ops::Range<u64>) -> Result<()> {
        let len = range.end - range.start;
        if len > self.options.control.limits.max_packet_bytes as u64 {
            self.lose(range.start, None);
            return Ok(());
        }
        let packet = Packet {
            track: 0,
            offset: range.start,
            time: Some(self.time_of(self.next)),
            duration: self.stream.decoded().map(|_| self.samples_of(self.next)),
            trim: Trim::default(),
            new_track: None,
            data: input.take(range.start, len as usize, "a packet of Musepack")?.into(),
        };
        match self.decoder.verify(&packet, &mut self.buffer) {
            Ok(()) => {
                self.end_run(!self.has_good_packet && self.options.trim_start);
                self.parts.push(Part::Copied(range));
                self.has_good_packet = true;
                self.next += 1;
                Ok(())
            }
            Err(error) if error.is_damage() => {
                self.lose(range.start, Some(range));
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// Decides what takes the place of damaged packets.
    fn end_run(&mut self, is_dropped: bool) {
        let run = std::mem::take(&mut self.run);
        let lost = std::mem::take(&mut self.lost);
        if run.is_empty() {
            return;
        }
        let kind = if is_dropped {
            ChangeKind::Removed
        } else {
            run.fate(self.options.damaged_sound, self.silence_left)
        };
        self.changes.push(run.change(kind, &self.track));
        if kind != ChangeKind::Removed {
            self.silence_left -= run.duration;
        }
        for (index, range) in lost {
            if kind == ChangeKind::Removed {
                let start = index.saturating_mul(self.stream.packet_samples());
                let samples = self.samples_of(index);
                self.removed += samples;
                self.removed_silence += self.stream.header.silence.saturating_sub(start).min(samples);
                continue;
            }
            self.parts.push(range.map_or_else(
                || Part::Silent {
                    frames: self.stream.frames_of(index),
                },
                Part::Copied,
            ));
        }
    }
}

pub(super) fn write(
    mut input: Input<'_>,
    start: u64,
    mut out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let first_pass = options.pass(&mut input, 0, 2);
    let (size, end) = (input.size(), foreign_tags::trailing_start(&mut input)?.max(start));
    let Some(stream) = Stream8::read(&mut input, start, end)? else {
        return old::write(input, (start, end), out, (&first_pass, options), changes);
    };
    if let Some(place) = stream.mended {
        changes.push(Change::new(ChangeKind::ByteCorrected, Some(place)));
    }
    let track = stream.track();
    let limit = time_to_samples(options.control.limits.max_silence, track.sample_rate);
    let form = stream.header.form;
    let mut rebuilder = Rebuilder {
        decoder: codecs::open(&track, &first_pass.control)?,
        stream: &stream,
        options: &first_pass,
        changes,
        track,
        buffer: AudioBuffer::default(),
        parts: Vec::new(),
        run: Run::default(),
        lost: Vec::new(),
        next: 0,
        silence_left: i64::try_from(limit).unwrap_or(i64::MAX),
        has_good_packet: false,
        removed: 0,
        removed_silence: 0,
    };

    let sounds = stream.pieces.iter().filter(|piece| matches!(piece, Piece::Sound(_)));
    let sounds = sounds.count() as u64;
    let is_cut_off = !stream.has_end && !matches!(stream.pieces.last(), Some(Piece::Gap(_)));
    let gaps = stream.pieces.len() as u64 - sounds + u64::from(is_cut_off);
    let expected = stream
        .decoded()
        .map(|decoded| decoded.div_ceil(stream.packet_samples()));
    // Without a length nothing tells how much is missing.
    let missing = expected.map_or(0, |expected| expected.saturating_sub(sounds));
    let shares = (0..gaps).map(|gap| missing / gaps + u64::from(gap < missing % gaps));
    // More than can become silence is not worth to be counted one by one.
    let most_shown = limit.div_ceil(stream.packet_samples()).saturating_add(1);
    let mut shares = shares.map(|share| (share, share.min(most_shown)));
    let at_end = is_cut_off.then_some(Piece::Gap(end));
    let last = stream.pieces.len() + usize::from(is_cut_off);
    for (piece, count) in stream.pieces.iter().chain(&at_end).zip(1..) {
        if expected.is_some_and(|expected| rebuilder.next >= expected) {
            break;
        }
        match piece {
            Piece::Sound(range) => {
                first_pass.control.report(range.start, size);
                rebuilder.add(&mut input, range.clone())?;
            }
            &Piece::Gap(offset) => {
                let (share, shown) = shares.next().unwrap_or_default();
                // A file that ends too early is not filled up.
                let is_open_end = count == last && !stream.has_end;
                if is_open_end {
                    rebuilder.end_run(first_pass.trim_end);
                }
                for _ in 0..shown {
                    first_pass.control.cancel.check()?;
                    rebuilder.lose(offset, None);
                }
                if is_open_end {
                    rebuilder.end_run(true);
                }
                let left_out = share - shown;
                rebuilder.next = rebuilder.next.saturating_add(left_out);
                rebuilder.removed = rebuilder
                    .removed
                    .saturating_add(left_out.saturating_mul(stream.packet_samples()));
            }
        }
    }
    if !rebuilder.has_good_packet {
        return Err(Error::new(ErrorKind::Damaged, "no packet of the file is whole"));
    }
    rebuilder.end_run(first_pass.trim_end);
    let Rebuilder {
        parts,
        next,
        mut removed,
        removed_silence,
        changes,
        ..
    } = rebuilder;
    // Packets that are missing where nothing looks wrong only shorten the sound.
    if let Some(expected) = expected.filter(|&expected| next < expected) {
        removed = removed.saturating_add((expected - next).saturating_mul(stream.packet_samples()));
        changes.push(Change::new(ChangeKind::Removed, None));
    }
    if changes.count() == 0 {
        changes.push(Change::new(ChangeKind::SizesCorrected, Some(start)));
    }

    drop(options.pass(&mut input, 1, 2));
    let silence = stream.header.silence - removed_silence.min(stream.header.silence);
    let samples = stream
        .header
        .samples
        .map(|samples| samples.saturating_sub(removed).max(1));
    let magic = out.position()?;
    out.write(&stream.render_start(samples, silence))?;
    for packet in &stream.front {
        out.copy(&mut input, packet.clone())?;
    }
    let mut table = SeekTable::begin(&mut out, magic, stream.header.packet_frames)?;
    for part in parts {
        table.add_packet(&mut out)?;
        match part {
            Part::Copied(range) => {
                out.write(&packet_header(SOUND, range.end - range.start))?;
                out.copy(&mut input, range)?;
            }
            Part::Silent { frames } => {
                let data = silent_packet(form, frames, &options.control.cancel)?;
                out.write(&packet_header(SOUND, data.len() as u64))?;
                out.write(&data)?;
            }
        }
    }
    table.finish(&mut out)?;
    for packet in &stream.chapters {
        out.copy(&mut input, packet.clone())?;
    }
    out.write(&packet_header(END, 0))?;
    out.copy(&mut input, end..size)?;
    out.flush()
}
