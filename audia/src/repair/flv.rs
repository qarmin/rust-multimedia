//! Copies the good tags of FLV and puts silent packets in the place of damaged and lost ones.

use std::borrow::Cow;

use md5::{Digest, Md5};

use super::{
    Change, ChangeKind, Changes, DamagedSound, RepairOptions,
    filler::{Filler, filler_of, forget_checksum},
    run::Run,
};
use crate::{
    codecs::{self, Decoder},
    containers::{
        Demuxer,
        flv::{FAR_AHEAD, FlvFile, FlvWriter, Tag, TagRole},
    },
    error::{Error, ErrorKind, Result},
    input::Input,
    media::{Codec, Packet, Track},
    output::Output,
    samples::{AudioBuffer, time_to_samples},
};

/// A packet that waits for the next good one.
struct Damaged {
    tag: Tag,
    data: Vec<u8>,
    samples: i64,
}

/// A tag of the old file with sound.
struct Found {
    tag: Tag,
    /// With their lengths in samples. MP3 may have several frames in a tag, and long PCM is handed out in several parts.
    packets: Vec<(Vec<u8>, i64)>,
    /// In samples.
    time: i64,
    is_good: bool,
}

impl Found {
    fn samples(&self) -> i64 {
        self.packets.iter().map(|(_, samples)| samples).sum()
    }

    fn usual(&self) -> i64 {
        self.packets.last().map_or(0, |(_, samples)| *samples)
    }
}

struct Rebuilder<'w, 'o> {
    writer: FlvWriter<'w>,
    options: &'o RepairOptions,
    changes: &'o mut Changes,
    track: Track,
    /// `None` for codecs that are only copied.
    decoder: Option<Box<dyn Decoder>>,
    filler: Option<Box<dyn Filler>>,
    run: Run,
    damaged: Vec<Damaged>,
    has_sound: bool,
    /// Of the good packets, when the file tells the one of the whole sound.
    md5: Option<Md5>,
    sound: Vec<u8>,
    /// Nothing else would lose its place in time.
    is_alone: bool,
    /// Where the first packet begins, in samples.
    first: i64,
    /// Where the next packet should begin in the old file, in samples.
    expected: i64,
    /// Where the last packet that the decoder got ends. A tag may hold several.
    heard: i64,
    /// Samples in the last good packet.
    usual: i64,
    /// Samples that were left out so far.
    removed: i64,
    silence_left: i64,
    /// Milliseconds of the first packet.
    origin: i64,
    /// Of the last packet in the new file.
    last_time: i32,
    samples: AudioBuffer,
}

pub(super) fn write(
    input: Input<'_>,
    start: u64,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let FlvFile {
        mut demuxer,
        tags,
        sound,
        ..
    } = FlvFile::open_to_copy(input, start)?;
    let [track] = demuxer.tracks.clone();
    let decoder = match codecs::open(&track, &options.control) {
        Ok(decoder) => Some(decoder),
        Err(error) if error.kind() == ErrorKind::Unsupported => None,
        Err(error) => return Err(error),
    };
    let mut writer = FlvWriter::start(out, demuxer.input(), start, sound)?;
    let has_config = tags.iter().any(|tag| tag.role == TagRole::Config);
    if track.codec == Codec::Aac && !has_config {
        writer.add_config(&track.codec_config)?;
        changes.push(Change::new(ChangeKind::DescriptionRewritten, None));
    }
    let size = demuxer.source_size();
    let mut next = demuxer.next_packet()?.map(owned);
    // What an encoder put in front of the sound has times below 0.
    let first = next.as_ref().and_then(|packet| packet.time).unwrap_or(0).min(0);
    let limit = time_to_samples(options.control.limits.max_silence, track.sample_rate);
    let packets = || tags.iter().filter(|tag| tag.role == TagRole::Packet);
    let mut rebuilder = Rebuilder {
        writer,
        options,
        changes,
        md5: codecs::stored_md5(&track).map(|_| Md5::new()),
        filler: decoder.as_ref().and_then(|_| filler_of(&track)),
        track,
        decoder,
        run: Run::default(),
        damaged: Vec::new(),
        has_sound: false,
        sound: Vec::new(),
        is_alone: !tags.iter().any(|tag| tag.role == TagRole::Picture),
        first,
        expected: first,
        heard: first,
        usual: 0,
        removed: 0,
        silence_left: i64::try_from(limit).unwrap_or(i64::MAX),
        origin: packets().find_map(|tag| tag.time).map_or(0, i64::from),
        last_time: i32::MIN,
        samples: AudioBuffer::default(),
    };
    for &tag in &tags {
        options.control.report(tag.offset, size);
        if tag.role != TagRole::Packet {
            let time = tag.time.unwrap_or(0);
            rebuilder.writer.copy(demuxer.input(), tag, time)?;
            continue;
        }
        let mut found: Option<Found> = None;
        while let Some(packet) = next.take_if(|packet| packet.offset < tag.end()) {
            let is_good = rebuilder.is_right(&packet)?;
            let samples = packet.duration.unwrap_or(0).cast_signed();
            if let Some(found) = &mut found {
                found.packets.push((packet.data.into_owned(), samples));
                found.is_good &= is_good;
            } else {
                found = Some(Found {
                    tag,
                    time: packet.time.unwrap_or(0),
                    packets: vec![(packet.data.into_owned(), samples)],
                    is_good,
                });
            }
            next = demuxer.next_packet()?.map(owned);
        }
        if let Some(found) = found {
            rebuilder.take(demuxer.input(), found)?;
        }
    }
    rebuilder.finish(demuxer.input())
}

/// The demuxer has to go on before the packet is dealt with.
fn owned(packet: Packet<'_>) -> Packet<'static> {
    let Packet {
        track,
        offset,
        time,
        duration,
        trim,
        new_track,
        data,
    } = packet;
    Packet {
        track,
        offset,
        time,
        duration,
        trim,
        new_track,
        data: Cow::Owned(data.into_owned()),
    }
}

impl Rebuilder<'_, '_> {
    /// What cannot be judged is right.
    fn is_right(&mut self, packet: &Packet<'_>) -> Result<bool> {
        let Some(decoder) = &mut self.decoder else {
            return Ok(true);
        };
        let time = packet.time.unwrap_or(self.heard);
        if time > self.heard {
            decoder.reset();
        }
        self.heard = time + packet.duration.unwrap_or(0).cast_signed();
        match codecs::judge(&mut **decoder, packet, &mut self.samples, self.md5.is_some()) {
            Ok(()) => {
                if let Some(md5) = &mut self.md5 {
                    self.sound.clear();
                    self.samples.write_bytes(&mut self.sound);
                    md5.update(&self.sound);
                }
                Ok(true)
            }
            Err(error) if error.is_damage() => Ok(false),
            Err(error) if error.kind() == ErrorKind::Unsupported => Ok(true),
            Err(error) => Err(error),
        }
    }

    /// Milliseconds of a place in the new file.
    fn millis(&self, sample: i64) -> i32 {
        const TIME_UNITS: i128 = 1000;
        let rate = i128::from(self.track.sample_rate.max(1));
        let millis = (i128::from(sample - self.first) * TIME_UNITS + rate / 2).div_euclid(rate);
        i32::try_from(millis + i128::from(self.origin)).unwrap_or(i32::MAX)
    }

    fn take(&mut self, input: &mut Input<'_>, found: Found) -> Result<()> {
        let missing = found.time - self.expected;
        if missing > 0 {
            self.run.add(found.tag.offset, self.expected, missing, &[]);
        }
        self.expected = found.time + found.samples();
        if !found.is_good {
            self.lose(found);
            return Ok(());
        }
        if !self.run.is_empty() {
            if let Some(filler) = &mut self.filler
                && !self.has_sound
                && let Some((packet, _)) = found.packets.first()
            {
                filler.imitate(packet);
            }
            self.usual = self.usual.max(found.usual());
            self.end_run(input, Some(&found))?;
        }
        let time = self.time_of(&found);
        if let Some(filler) = &self.filler
            && found
                .packets
                .first()
                .is_some_and(|(packet, _)| !filler.has_all_of(packet))
        {
            return self.silence_start(&found);
        }
        if let Some(filler) = &mut self.filler {
            found.packets.iter().for_each(|(packet, _)| filler.went_on(packet));
        }
        self.has_sound = true;
        self.usual = found.usual();
        self.last_time = time;
        self.writer.copy(input, found.tag, time)
    }

    /// Frames at the start of a good tag need some that are not in the new file.
    fn silence_start(&mut self, found: &Found) -> Result<()> {
        let mut time = found.time;
        for (packet, samples) in &found.packets {
            let incomplete = self.filler.as_mut().filter(|filler| !filler.has_all_of(packet));
            let silence = incomplete.and_then(|filler| filler.silence_in(packet));
            if silence.is_some() {
                self.run.add(found.tag.offset, time, *samples, &[]);
            } else {
                if let Some(filler) = &mut self.filler {
                    filler.went_on(packet);
                }
                self.has_sound = true;
                self.usual = *samples;
            }
            let place = self.millis(time - self.removed);
            self.write_packet(place, silence.as_deref().unwrap_or(packet))?;
            time += samples;
        }
        let run = std::mem::take(&mut self.run);
        if !run.is_empty() {
            self.changes.push(run.change(ChangeKind::Silenced, &self.track));
        }
        Ok(())
    }

    fn lose(&mut self, found: Found) {
        self.run.add(found.tag.offset, found.time, found.samples(), &[]);
        let tag = found.tag;
        let packets = found.packets.into_iter();
        self.damaged
            .extend(packets.map(|(data, samples)| Damaged { tag, data, samples }));
    }

    /// The time that the old file tells, as long as it can be right.
    fn time_of(&self, found: &Found) -> i32 {
        let counted = self.millis(found.time - self.removed);
        let latest = counted.saturating_add(FAR_AHEAD);
        let told = found
            .tag
            .time
            .filter(|&time| self.removed == 0 && time >= self.last_time && time <= latest);
        told.unwrap_or_else(|| counted.max(self.last_time))
    }

    fn write_packet(&mut self, time: i32, packet: &[u8]) -> Result<()> {
        self.last_time = self.last_time.max(time);
        self.writer.add_packet(self.last_time, packet)
    }

    /// Writes what takes the place of damaged and lost packets in front of a good one.
    fn end_run(&mut self, input: &mut Input<'_>, next: Option<&Found>) -> Result<()> {
        let run = std::mem::take(&mut self.run);
        let damaged = std::mem::take(&mut self.damaged);
        if run.is_empty() {
            return Ok(());
        }
        let is_dropped = match next {
            Some(_) => !self.has_sound && self.options.trim_start,
            None => self.options.trim_end,
        };
        let wanted = if is_dropped {
            DamagedSound::Remove
        } else {
            self.options.damaged_sound
        };
        // The tags tell when the sound goes on, so nothing moves.
        if !self.is_alone && run.duration > self.silence_left {
            if let Some(filler) = &mut self.filler {
                filler.forget();
            }
            self.changes.push(run.change(ChangeKind::Removed, &self.track));
            return Ok(());
        }
        let kind = match run.fate(wanted, self.silence_left) {
            ChangeKind::Removed if !self.is_alone => ChangeKind::Silenced,
            kind => kind,
        };
        let start = run.time - self.removed;
        let end = start + run.duration;
        let is_filled = match kind {
            ChangeKind::Removed => {
                // The levels of the next packet of HE-AAC are differences to those that are gone.
                let stays = if self.has_sound && self.track.codec == Codec::Aac && self.has_high_bands() {
                    self.fill((start, start + self.usual), &[], next.is_some())? - start
                } else {
                    0
                };
                self.removed += run.duration - stays;
                if let Some(filler) = &mut self.filler {
                    filler.forget();
                }
                false
            }
            ChangeKind::Kept if !damaged.is_empty() => {
                let of_tags = damaged.chunk_by(|one, other| one.tag.offset == other.tag.offset);
                for Damaged { tag, .. } in of_tags.filter_map(<[_]>::first) {
                    self.last_time = tag.time.unwrap_or(self.last_time).max(self.last_time);
                    self.writer.copy(input, *tag, self.last_time)?;
                }
                true
            }
            _ => {
                self.silence_left -= run.duration;
                self.fill((start, end), &damaged, next.is_some())? > start
            }
        };
        let kind = if is_filled { kind } else { ChangeKind::Removed };
        self.changes.push(run.change(kind, &self.track));
        Ok(())
    }

    fn has_high_bands(&self) -> bool {
        const CORE_SAMPLES: i64 = 1024;
        self.usual > CORE_SAMPLES
    }

    /// Writes silence between two samples of the new file and returns where it ends.
    fn fill(&mut self, (start, end): (i64, i64), damaged: &[Damaged], has_next: bool) -> Result<i64> {
        let Some(mut filler) = self.filler.take() else {
            return Ok(start);
        };
        let mut time = start;
        let of_damaged: i64 = damaged.iter().map(|damaged| damaged.samples).sum();
        let mut lost = end - start - of_damaged;
        let mut damaged = damaged.iter().peekable();
        let is_pcm = matches!(self.track.codec, Codec::Pcm(_));
        loop {
            // Which of them came first matters to nobody, all of it is silent.
            let (old, samples) = if let Some(damaged) = damaged.next() {
                (Some(&damaged.data), damaged.samples)
            } else if is_pcm && lost > 0 {
                (None, lost.min(self.usual.max(1)))
            } else if lost > self.usual / 2 && self.usual > 0 {
                (None, self.usual)
            } else {
                break;
            };
            if old.is_none() {
                lost -= samples;
            }
            let is_last = damaged.peek().is_none() && lost <= self.usual / 2;
            filler.expect_good(has_next && is_last);
            let silence = old.and_then(|old| filler.silence_in(old));
            let Some(silence) = silence.or_else(|| filler.silence(u32::try_from(samples).unwrap_or(0))) else {
                break;
            };
            self.write_packet(self.millis(time), &silence)?;
            time += samples;
        }
        self.filler = Some(filler);
        Ok(time)
    }

    fn finish(mut self, input: &mut Input<'_>) -> Result<()> {
        if !self.has_sound {
            return Err(Error::new(ErrorKind::Damaged, "no packet of the file is whole"));
        }
        self.end_run(input, None)?;
        // Packets at both ends may be missing without a trace.
        let md5: Option<[u8; 16]> = self.md5.take().map(|md5| md5.finalize().into());
        let is_same_sound = self.changes.count() == 0 && md5 == codecs::stored_md5(&self.track);
        if self.changes.count() == 0 {
            self.changes.push(Change::new(ChangeKind::SizesCorrected, None));
        }
        if !is_same_sound && let Some(config) = forget_checksum(&self.track) {
            self.writer.replace_config(&self.track.codec_config, &config)?;
        }
        let end = f64::from(self.millis(self.expected - self.removed)) / 1000.0;
        // Pictures may end later than the sound.
        let is_shorter = self.is_alone && self.writer.told_duration().is_some_and(|told| told > end + 1.0);
        let is_wrong = is_shorter || self.removed > 0 && self.is_alone;
        self.writer.finish(is_wrong.then_some(end))
    }
}
