//! Writes Matroska with new clusters around the good packets. The file tells the time of nearly every packet, so lost sound is replaced by silence of the right length.

mod headless;
mod sound;

use std::{borrow::Cow, time::Duration};

use md5::Digest;

pub(super) use self::headless::{is_described, write_headless};
use self::sound::{Damaged, NANOSECONDS, Sound};
use super::{Change, ChangeKind, Changes, DamagedSound, RepairOptions, filler::forget_checksum};
use crate::{
    codecs,
    containers::{
        Demuxer,
        matroska::{BlockPlace, Content, Frame, MatroskaDemuxer, SegmentWriter, Step},
    },
    error::{Error, ErrorKind, Result},
    input::Input,
    media::Codec,
    output::Output,
};

/// Silent packets in a short file, enough for more than a minute. Longer ones may get one for every few bytes.
const SILENT_PACKETS: u64 = 1 << 12;
const BYTES_FOR_SILENT_PACKET: u64 = 8;
const MOST_SILENT_PACKETS: u64 = 1 << 18;
/// Bytes of silence in a file that is shorter. Longer ones may get as much as they have.
const SILENCE_BYTES: u64 = 1 << 20;
/// Silent packets of a gap that the decoder hears.
const HEARD_PACKETS: usize = 4;
/// Samples of a silent packet of PCM, which has no length of its own.
const PCM_SAMPLES: u32 = 1024;

/// Where everything goes.
struct Target<'t, 'w> {
    writer: SegmentWriter,
    out: Output<'w>,
    changes: &'t mut Changes,
    options: &'t RepairOptions,
    /// Nanoseconds of a tick.
    scale: u64,
    /// There is nothing else that a change of times would tear apart.
    is_alone: bool,
    silent_packets: u64,
    most_silent_packets: u64,
    silence_bytes_left: u64,
    /// End of all sound and pictures, in nanoseconds.
    end: i128,
}

impl Target<'_, '_> {
    fn ticks(&self, sound: &Sound, sample: i64) -> i64 {
        let scale = i128::from(self.scale) * i128::from(sound.rate);
        let nanoseconds = i128::from(sample.saturating_sub(sound.removed)) * NANOSECONDS;
        i64::try_from((nanoseconds + scale / 2).div_euclid(scale)).unwrap_or(0)
    }

    fn note_end(&mut self, sound: &Sound, sample: i64, discarded: i64) {
        let end = i128::from(sample.saturating_sub(sound.removed)) * NANOSECONDS / i128::from(sound.rate);
        self.end = self.end.max(end - i128::from(discarded.max(0)));
    }

    /// Writes a packet of its own, packed like all of the track.
    fn add(
        &mut self,
        input: &mut Input<'_>,
        sound: &Sound,
        (start, discarded): (i64, i64),
        content: Content,
    ) -> Result<()> {
        let content = match content {
            Content::New(data) => {
                let Some(data) = sound.packing.pack(data) else {
                    return Ok(());
                };
                Content::New(data)
            }
            content @ Content::File(_) => content,
        };
        let ticks = self.ticks(sound, start);
        self.writer
            .add(input, (sound.number, ticks, discarded), content, &mut self.out)
    }

    /// Writes a silent packet and returns where it ends. Players make their own silence when there is no room for more of it.
    fn add_silence(
        &mut self,
        input: &mut Input<'_>,
        sound: &mut Sound,
        (start, discarded): (i64, i64),
        data: Vec<u8>,
    ) -> Result<i64> {
        sound.md5 = None;
        let samples = i64::from(sound.duration(&data).unwrap_or(0));
        let end = start.saturating_add(samples);
        let bytes_left = self.silence_bytes_left.checked_sub(data.len() as u64);
        let Some(bytes_left) = bytes_left.filter(|_| self.silent_packets < self.most_silent_packets) else {
            return Ok(end);
        };
        self.silence_bytes_left = bytes_left;
        self.silent_packets += 1;
        let place = Frame {
            stream: 0,
            offset: 0,
            bytes: data.len() as u64,
            told: None,
            discarded: 0,
        };
        // More of it changes nothing.
        if sound.silent_packets < HEARD_PACKETS {
            sound.hear_silence(&place, &data)?;
        }
        sound.silent_packets += 1;
        self.note_end(sound, end, discarded);
        self.add(input, sound, (start, discarded), Content::New(data))?;
        Ok(end)
    }

    /// Decides what takes the place of damaged and lost packets, up to the sample `end` where the good packet `next` begins. Returns where that is after what was written.
    fn end_run(&mut self, input: &mut Input<'_>, sound: &mut Sound, end: i64, next: Option<&[u8]>) -> Result<i64> {
        let damaged = std::mem::take(&mut sound.damaged);
        // Blocks cannot tell a time in front of the file, so silence there would push everything else back.
        let start = sound.expected.unwrap_or(end).max(sound.removed).min(end);
        let samples = end - start;
        let first = damaged.first().map(|damaged| damaged.frame.offset);
        let is_lost = sound.lost.is_some();
        let offset = sound.lost.take().into_iter().chain(first).min();
        if samples <= 0 && damaged.is_empty() {
            self.changes.push(Change::new(ChangeKind::ForeignBytesRemoved, offset));
            return Ok(end);
        }
        let is_dropped = match next {
            Some(_) => !sound.has_sound && self.options.trim_start,
            None => self.options.trim_end,
        };
        let is_removed = is_dropped || self.options.damaged_sound == DamagedSound::Remove;
        if is_removed && self.is_alone {
            self.changes
                .push(sound.change(ChangeKind::Removed, offset, start, samples));
            return self.remove(input, sound, (start, end));
        }
        if self.options.damaged_sound == DamagedSound::Keep && !damaged.is_empty() {
            self.changes
                .push(sound.change(ChangeKind::Kept, offset, start, samples));
            let mut time = start;
            for Damaged { frame, data } in damaged {
                let place = frame.offset..frame.offset + frame.bytes;
                self.add(input, sound, (time.min(end), frame.discarded), Content::File(place))?;
                time = time.saturating_add(i64::from(sound.duration(&data).unwrap_or(sound.usual)));
            }
            return Ok(end);
        }
        sound.silence_left -= samples;
        let count = self.silent_packets;
        sound.silent_packets = 0;
        if let Some(decoder) = &mut sound.decoder {
            decoder.reset();
        }
        let end = self.fill(input, sound, (start, end), (&damaged, is_lost), next)?;
        let kind = if self.silent_packets > count {
            ChangeKind::Silenced
        } else {
            ChangeKind::Removed
        };
        self.changes.push(sound.change(kind, offset, start, samples));
        Ok(end)
    }

    /// Leaves sound out. Of HE-AAC one silent packet stays, because the levels of the next one are differences to those that are gone.
    fn remove(&mut self, input: &mut Input<'_>, sound: &mut Sound, (start, end): (i64, i64)) -> Result<i64> {
        sound.go_back()?;
        let mut stays = 0;
        let is_replicated = sound.track.codec == Codec::Aac && sound.track.sample_rate != sound.rate;
        if is_replicated
            && sound.has_sound
            && let Some(filler) = &mut sound.filler
            && let Some(silence) = {
                filler.expect_good(true);
                filler.silence(sound.usual)
            }
        {
            stays = self.add_silence(input, sound, (start, 0), silence)? - start;
        }
        sound.removed = sound.removed.saturating_add(end - start - stays);
        Ok(end)
    }

    /// Writes silence and returns where the next packet has to begin.
    fn fill(
        &mut self,
        input: &mut Input<'_>,
        sound: &mut Sound,
        (start, end): (i64, i64),
        (damaged, is_lost): (&[Damaged], bool),
        next: Option<&[u8]>,
    ) -> Result<i64> {
        let Some(mut filler) = sound.filler.take() else {
            return Ok(end);
        };
        let rounding = self.rounding(sound);
        let mut time = start;
        let chain = next.and_then(|next| filler.fill(end - start, next));
        let is_chain = chain.is_some();
        for packet in chain.into_iter().flatten() {
            filler.went_on(&packet);
            time = self.add_silence(input, sound, (time, 0), packet)?;
        }
        if is_chain {
            // What the last of these blocks gives comes together with the next one.
            sound.filler = Some(filler);
            return Ok(end);
        }
        let damaged_count = damaged.len();
        // When only whole packets were damaged, each of them gets its own silence.
        let lengths = damaged.iter().map(|damaged| sound.duration(&damaged.data));
        let lengths: Option<Vec<_>> = lengths.collect();
        let lengths = lengths.filter(|lengths| {
            let sum: i64 = lengths.iter().copied().map(i64::from).sum();
            !lengths.is_empty() && sum.abs_diff(end - start) <= rounding.unsigned_abs()
        });
        let is_all = lengths.is_some() && !is_lost;
        for (length, (index, damaged)) in lengths.into_iter().flatten().zip(damaged.iter().enumerate()) {
            filler.expect_good(index + 1 == damaged_count);
            let silence = filler.silence_in(&damaged.data);
            let Some(silence) = silence.or_else(|| filler.silence(length)) else {
                break;
            };
            time = self.add_silence(input, sound, (time, damaged.frame.discarded), silence)?;
        }
        // Several units of TrueHD fit into what may be rounded.
        let most_left = if is_all {
            rounding
        } else {
            rounding.min(i64::from(sound.usual / 2).max(1))
        };
        while end - time > most_left && self.silent_packets < self.most_silent_packets {
            let left = u32::try_from(end - time).unwrap_or(u32::MAX);
            let usual = if matches!(sound.track.codec, Codec::Pcm(_)) {
                sound.usual.max(PCM_SAMPLES)
            } else {
                sound.usual
            };
            filler.expect_good(left <= usual.saturating_add(rounding.unsigned_abs() as u32));
            let Some(silence) = filler.silence(left.min(usual)) else {
                break;
            };
            let samples = sound.duration(&silence).map_or(0, i64::from);
            if samples == 0 || samples > end - time + rounding {
                break;
            }
            time = self.add_silence(input, sound, (time, 0), silence)?;
        }
        sound.filler = Some(filler);
        let is_exact = time.abs_diff(end) <= rounding.unsigned_abs();
        Ok(if is_exact { time } else { end })
    }

    /// Samples by which times in the file may be wrong.
    fn rounding(&self, sound: &Sound) -> i64 {
        sound.samples(2 * i128::from(self.scale)).saturating_add(1)
    }

    /// Where a good packet begins: behind the last one, unless the file tells of a gap.
    fn start_of(&self, sound: &Sound, frame: &Frame, samples: i64) -> i64 {
        let told = frame.told.map(|told| sound.samples(told));
        let expected = sound.expected.or(told).unwrap_or(0);
        let gap = told.map_or(0, |told| told.saturating_sub(expected));
        let rounding = self.rounding(sound);
        let least = if sound.damaged.is_empty() {
            rounding.max(samples / 2)
        } else {
            rounding
        };
        // Damaged packets of Vorbis may tell a wrong length, for others the file is wrong when it has no room for them.
        let known = sound.length_of_damaged();
        let is_too_early = !matches!(sound.track.codec, Codec::Vorbis) && gap < known - rounding;
        if told.is_none() || gap < -rounding || gap > sound.silence_left || is_too_early {
            return expected.saturating_add(known);
        }
        if gap <= least {
            return expected;
        }
        // Mostly some whole packets are missing.
        let whole = (gap + samples / 2).checked_div(samples).unwrap_or(0) * samples;
        let is_whole = whole.abs_diff(gap) <= rounding.unsigned_abs();
        expected.saturating_add(if is_whole { whole } else { gap })
    }

    /// Takes a block of sound with the packets in it. `cut` is the end of what can be good of it.
    fn take_block(
        &mut self,
        input: &mut Input<'_>,
        sound: &mut Sound,
        (block, frames, cut): (&BlockPlace, Vec<Frame>, u64),
    ) -> Result<()> {
        let mut packets = Vec::with_capacity(frames.len());
        let limit = self.options.control.limits.max_packet_bytes as u64;
        for frame in frames {
            if frame.bytes > limit {
                sound.lost = sound.lost.or(Some(frame.offset));
                continue;
            }
            let data = input.exactly(frame.offset, frame.bytes as usize, "a packet")?;
            let control = &self.options.control;
            let data = sound
                .packing
                .unpack(data, control.limits.max_packet_bytes, &control.cancel)?;
            let is_whole = data.is_some() && frame.offset + frame.bytes <= cut;
            let data = data.map(Cow::into_owned).unwrap_or_default();
            let is_good = is_whole && sound.is_right(frame.offset, &data)?;
            packets.push((frame, data, is_good));
        }
        // A whole block is copied with everything that belongs to it.
        let is_usual = packets
            .iter()
            .all(|(_, data, is_good)| *is_good && sound.filler.as_ref().is_none_or(|filler| filler.has_all_of(data)));
        let mut can_copy = is_usual;
        let mut is_copied = false;
        for (index, (frame, data, is_good)) in packets.into_iter().enumerate() {
            if !is_good {
                sound.damaged.push(Damaged { frame, data });
                continue;
            }
            if !sound.damaged.is_empty() || sound.lost.is_some() {
                sound.expected = sound.expected.or(sound.origin);
            }
            // Of Vorbis it depends on the packet before, which may still change.
            let guess = sound.timing.clone().duration(&data, data.len() as u64).unwrap_or(0);
            let mut start = self.start_of(sound, &frame, i64::from(guess));
            if let Some(filler) = &mut sound.filler
                && !sound.has_sound
            {
                filler.imitate(&data);
                sound.usual = sound.usual.max(guess);
            }
            let has_gap = sound.expected.is_some_and(|expected| start > expected);
            if has_gap || !sound.damaged.is_empty() || sound.lost.is_some() {
                let is_foreign = !has_gap && sound.damaged.is_empty();
                start = self.end_run(input, sound, start, Some(&data))?;
                // It may need something of the packets that are gone.
                if !is_foreign && !sound.is_right(frame.offset, &data)? {
                    sound.expected = Some(start);
                    sound.damaged.push(Damaged { frame, data });
                    can_copy = false;
                    continue;
                }
            }
            let is_complete = sound.filler.as_ref().is_none_or(|filler| filler.has_all_of(&data));
            if !is_complete && let Some(silence) = sound.filler.as_mut().and_then(|filler| filler.silence_in(&data)) {
                let end = self.add_silence(input, sound, (start, frame.discarded), silence)?;
                self.changes
                    .push(sound.change(ChangeKind::Silenced, Some(frame.offset), start, end - start));
                sound.expected = Some(end);
                can_copy = false;
                continue;
            }
            let duration = sound.duration(&data);
            if let Some(filler) = &mut sound.filler {
                filler.went_on(&data);
            }
            sound.has_sound = true;
            sound.usual = duration.filter(|&samples| samples > 0).unwrap_or(sound.usual);
            let end = start.saturating_add(i64::from(duration.unwrap_or(0)));
            self.note_end(sound, end, frame.discarded);
            // Without a length the file has to tell where the next one begins. So it is after a packet that only prepares the next one, because encoders count it in several ways.
            sound.expected = duration.filter(|&samples| samples > 0).map(|_| end);
            sound.origin = Some(end);
            if can_copy && (is_copied || index == 0) {
                if !is_copied {
                    let ticks = self.ticks(sound, start);
                    let old = sound.samples(i128::from(block.ticks) * i128::from(self.scale));
                    let is_moved = sound.removed != 0 || old.abs_diff(start) > self.rounding(sound).unsigned_abs();
                    let ticks = if is_moved { ticks } else { block.ticks };
                    self.writer.copy_block(input, block, ticks, &mut self.out)?;
                    is_copied = true;
                }
                sound.was_copied(data);
                continue;
            }
            sound.was_copied(data);
            let place = frame.offset..frame.offset + frame.bytes;
            self.add(input, sound, (start, frame.discarded), Content::File(place))?;
        }
        Ok(())
    }

    /// The end of a track.
    fn finish(&mut self, input: &mut Input<'_>, sound: &mut Sound) -> Result<()> {
        sound.lost = None;
        if !sound.damaged.is_empty() {
            let end = sound.expected.unwrap_or(0).saturating_add(sound.length_of_damaged());
            self.end_run(input, sound, end, None)?;
        }
        let md5 = sound.md5.take().map(Digest::finalize);
        if codecs::stored_md5(&sound.track) != md5.map(Into::into)
            && let Some(config) = forget_checksum(&sound.track)
        {
            self.writer
                .replace_config(&sound.track.codec_config, &config, &mut self.out)?;
        }
        Ok(())
    }
}

/// With `is_length_wrong` the new length is measured even where the old one could be right.
pub(super) fn write(
    input: Input<'_>,
    (start, is_length_wrong): (u64, bool),
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    write_new(
        (MatroskaDemuxer::open(input, start)?, is_length_wrong),
        out,
        options,
        changes,
    )
}

fn write_new(
    (mut demuxer, is_length_wrong): (MatroskaDemuxer<'_>, bool),
    mut out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let size = demuxer.source_size();
    let description = demuxer.description();
    let old_duration = description.duration;
    let mut sounds = Vec::new();
    for (track, stream, timing) in demuxer.streams() {
        sounds.push(Sound::new(track, stream, timing, &options.control)?);
    }
    changes.push(Change::new(ChangeKind::TablesRewritten, None));
    let scale = description.scale;
    let is_alone = demuxer.is_alone();
    let is_only_sound = demuxer.is_only_sound();
    let writer = SegmentWriter::start(description, demuxer.input(), &mut out)?;
    let mut target = Target {
        writer,
        out,
        changes,
        options,
        scale,
        is_alone,
        silent_packets: 0,
        most_silent_packets: (size / BYTES_FOR_SILENT_PACKET).clamp(SILENT_PACKETS, MOST_SILENT_PACKETS),
        silence_bytes_left: size.max(SILENCE_BYTES),
        end: 0,
    };
    let mut held: Option<(BlockPlace, Vec<Frame>)> = None;
    let mut is_end_lost = false;
    loop {
        options.control.report(demuxer.position(), size);
        let (step, damage) = match demuxer.step() {
            Ok(step) => (step, None),
            Err(error) if error.is_damage() => (Step::Other, Some(error)),
            Err(error) => return Err(error),
        };
        // Whether a block is whole shows what follows it: when bytes are missing, others are in its place.
        if let Some((block, frames)) = held.take() {
            let next = demuxer.position();
            let last = frames.last().filter(|_| demuxer.has_lost_bytes());
            let cut = match (&damage, last) {
                (None, _) => block.place.end,
                (Some(_), None) => next,
                (Some(_), Some(last)) => next.min(last.offset),
            };
            let index = frames.first().map(|frame| frame.stream);
            if let Some(sound) = index.and_then(|index| sounds.get_mut(index)) {
                target.take_block(demuxer.input(), sound, (&block, frames, cut))?;
            } else if block.place.end <= cut && !is_only_sound {
                // Without other tracks nothing could play it.
                let time = i128::from(block.ticks) * i128::from(scale);
                target.end = target.end.max(time);
                target
                    .writer
                    .copy_block(demuxer.input(), &block, block.ticks, &mut target.out)?;
            }
        }
        if let Some(error) = damage {
            for sound in &mut sounds {
                sound.lost = sound.lost.or(error.offset());
            }
            is_end_lost |= error.kind() == ErrorKind::Truncated;
            continue;
        }
        match step {
            Step::End => break,
            Step::Cluster => target.writer.end_cluster(demuxer.input(), &mut target.out)?,
            Step::Block(block) => {
                let frames = demuxer.take_frames();
                let time = demuxer.cluster_time();
                for sound in &mut sounds {
                    let time = sound.samples(time);
                    sound.origin.get_or_insert(time);
                }
                held = Some((block, frames));
            }
            Step::Top(element) => target.writer.copy_top(demuxer.input(), element, &mut target.out)?,
            Step::Other => {}
        }
    }
    for sound in &mut sounds {
        target.finish(demuxer.input(), sound)?;
    }
    if !sounds.iter().any(|sound| sound.has_sound) {
        return Err(Error::new(ErrorKind::Damaged, "no packet of the file is whole"));
    }
    let end = target.end as f64 / scale as f64;
    let is_changed = is_end_lost || is_length_wrong || sounds.iter().any(|sound| sound.removed > 0);
    let is_sensible = Duration::try_from_secs_f64(old_duration * scale as f64 / NANOSECONDS as f64).is_ok();
    let duration = if is_changed || !is_sensible || old_duration < end - 1.0 {
        end
    } else {
        old_duration
    };
    let Target { writer, mut out, .. } = target;
    writer.finish(demuxer.input(), duration, &mut out)?;
    out.flush()
}
