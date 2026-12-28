//! Copies the good frames of MPEG audio, puts silent ones between them and corrects the description of the file.

use super::{Change, ChangeKind, Changes, DamagedSound, RepairOptions};
use crate::{
    codecs::{
        Decoder,
        mpeg::{MpegDecoder, header::FrameHeader, layer3::MAX_BACK, rewrite},
    },
    containers::{
        Demuxer,
        mpeg::{Description, Gapless, MpegFile, MpegWriter},
    },
    error::{Error, ErrorKind, Result},
    input::Input,
    media::{TimeBase, Track},
    output::Output,
    samples::{AudioBuffer, time_to_samples},
};

/// Sound that cannot be saved.
enum Piece {
    /// Frames of which nothing is left.
    Missing(u64),
    Frame {
        header: FrameHeader,
        data: Vec<u8>,
        /// Length that the header tells, which the last frame of a cut file does not have.
        bytes: usize,
    },
}

/// Damaged pieces that follow each other.
#[derive(Default)]
struct Run {
    pieces: Vec<Piece>,
    /// In ticks.
    duration: i64,
    /// Place and time in the old file.
    start: Option<(u64, i64)>,
}

impl Run {
    fn add(&mut self, piece: Piece, offset: u64, time: i64, duration: i64) {
        self.start.get_or_insert((offset, time));
        self.duration = self.duration.saturating_add(duration);
        self.pieces.push(piece);
    }
}

struct Rebuilder<'w, 'o> {
    writer: MpegWriter<'w>,
    options: &'o RepairOptions,
    changes: &'o mut Changes,
    track: Track,
    decoder: MpegDecoder,
    /// The last good frame, which is taken for missing ones.
    model: Option<(FrameHeader, Vec<u8>)>,
    run: Run,
    /// Bytes behind the last place where sound was lost, as far as frames can reach back.
    kept: usize,
    /// Of the old file, with the missing ones.
    frames: u64,
    is_start_dropped: bool,
    is_end_dropped: bool,
    /// In ticks.
    silence_left: i64,
    /// Room for the next silent frame.
    frame: Vec<u8>,
    /// Frames lost in each gap, the next one last.
    lost: Vec<u64>,
}

pub(super) fn write(
    input: Input<'_>,
    start: u64,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let mut file = MpegFile::open(input, start)?;
    if !file.lead.is_empty() {
        changes.push(Change::new(ChangeKind::ForeignBytesRemoved, Some(file.lead.start)));
    }
    let mut first_frame = None;
    if let Some(Description { place, .. }) = &file.description {
        let bytes = (place.end - place.start) as usize;
        let frame = file.demuxer.input().exactly(place.start, bytes, "the first frame")?;
        first_frame = Some(frame.to_vec());
        changes.push(Change::new(ChangeKind::DescriptionRewritten, Some(place.start)));
    }
    let lost = lost_frames(&mut file)?;
    let track = file.demuxer.track().clone();
    let limit = time_to_samples(options.control.limits.max_silence, track.sample_rate);
    let rebuilder = Rebuilder {
        writer: MpegWriter::new(out, first_frame.as_deref())?,
        options,
        changes,
        decoder: MpegDecoder::new(&track),
        model: None,
        run: Run::default(),
        kept: MAX_BACK,
        frames: 0,
        is_start_dropped: false,
        is_end_dropped: false,
        silence_left: ticks(track.time_base, limit, track.sample_rate),
        track,
        frame: Vec::new(),
        lost,
    };
    let mut out = rebuilder.copy_frames(&mut file)?;
    let size = file.demuxer.source_size();
    out.copy(file.demuxer.input(), file.sound.end..size)?;
    out.flush()
}

/// Frames lost in each gap between good ones, from the last gap to the first. The length of a gap only tells what became unreadable, the announced number of frames also what is no longer in the file.
fn lost_frames(file: &mut MpegFile<'_>) -> Result<Vec<u64>> {
    let mut gaps = Vec::new();
    let mut gap: Option<i64> = None;
    let mut frames = 0;
    let mut expected = file.demuxer.next_time();
    let is_whole = loop {
        match file.demuxer.next_packet() {
            Ok(Some(packet)) => {
                let time = packet.time.unwrap_or_default();
                let duration = packet.duration.unwrap_or_default().cast_signed().max(1);
                if let Some(start) = gap.take() {
                    gaps.push((time.saturating_sub(start) / duration).unsigned_abs());
                }
                let header = FrameHeader::parse(&packet.data);
                let bytes = packet.data.len();
                expected = time.saturating_add(duration);
                frames += 1;
                if header.is_some_and(|header| file.demuxer.frame_bytes(&header) > bytes) {
                    break false;
                }
            }
            Ok(None) => break gap.is_none(),
            Err(error) if error.is_damage() => {
                gap.get_or_insert(expected);
            }
            Err(error) => return Err(error),
        }
    };
    file.demuxer.seek(file.demuxer.track().id, i64::MIN)?;
    let description = file.description.as_ref().filter(|_| is_whole);
    if let Some(announced) = description.and_then(|description| description.frames) {
        correct(&mut gaps, u64::from(announced).saturating_sub(frames));
    }
    gaps.reverse();
    Ok(gaps)
}

/// Changes the numbers so that their sum is `total`.
fn correct(gaps: &mut [u64], total: u64) {
    let estimated: u64 = gaps.iter().sum();
    let count = gaps.len() as u64;
    let missing = total.saturating_sub(estimated);
    let mut unwanted = estimated.saturating_sub(total);
    for (index, gap) in (0..).zip(gaps) {
        *gap += missing / count + u64::from(index < missing % count);
        let less = unwanted.min(*gap);
        *gap -= less;
        unwanted -= less;
    }
}

fn ticks(base: TimeBase, samples: u64, sample_rate: u32) -> i64 {
    base.ticks_of_samples(i64::try_from(samples).unwrap_or(i64::MAX), sample_rate)
}

impl<'w> Rebuilder<'w, '_> {
    fn copy_frames(mut self, file: &mut MpegFile<'_>) -> Result<Output<'w>> {
        let control = self.options.control.clone();
        let size = file.demuxer.source_size();
        let mut samples = AudioBuffer::default();
        let mut foreign = None;
        let mut end = file.sound.start;
        let mut expected = file.demuxer.next_time();
        loop {
            let packet = match file.demuxer.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(error) if error.is_damage() => {
                    foreign = foreign.or(error.offset());
                    self.decoder.reset();
                    continue;
                }
                Err(error) => return Err(error),
            };
            let offset = packet.offset;
            control.report(offset, size);
            let time = packet.time.unwrap_or_default();
            let duration = packet.duration.unwrap_or_default().cast_signed().max(1);
            if let Some(track) = &packet.new_track {
                self.track = (**track).clone();
                self.decoder = MpegDecoder::new(track);
            }
            let result = self.decoder.decode(&packet, &mut samples);
            let data = packet.data.into_owned();
            let Some(header) = FrameHeader::parse(&data) else {
                continue;
            };

            if let Some(foreign) = foreign.take() {
                let frames = self.lost.pop().unwrap_or_default();
                if frames == 0 {
                    // The bytes were put between good frames.
                    self.changes
                        .push(Change::new(ChangeKind::ForeignBytesRemoved, Some(foreign)));
                } else {
                    let missing = duration.saturating_mul(i64::try_from(frames).unwrap_or(i64::MAX));
                    self.frames += frames;
                    self.run.add(Piece::Missing(frames), foreign, expected, missing);
                }
            } else if offset > end {
                self.copy_between(file.demuxer.input(), end..offset)?;
            }
            expected = time.saturating_add(duration);
            end = offset + data.len() as u64;
            self.frames += 1;
            match result {
                Ok(()) => self.add_good(header, data, (offset, time, duration))?,
                Err(error) if error.is_damage() => {
                    let bytes = file.demuxer.frame_bytes(&header);
                    self.run
                        .add(Piece::Frame { header, data, bytes }, offset, time, duration);
                }
                Err(error) => return Err(error),
            }
        }
        if self.model.is_none() {
            return Err(Error::new(ErrorKind::Damaged, "no frame of the file is whole"));
        }
        if self.run.start.is_some() {
            self.is_end_dropped = self.end_run(self.options.trim_end)? == ChangeKind::Removed;
        }
        if foreign.is_some() {
            self.changes.push(Change::new(ChangeKind::ForeignBytesRemoved, foreign));
        } else {
            self.copy_between(file.demuxer.input(), end..file.sound.end)?;
        }
        let description = file.description.as_ref();
        let gapless = description.and_then(|description| self.gapless(description));
        self.writer.finish(gapless)
    }

    /// Copies tags that stand between frames.
    fn copy_between(&mut self, input: &mut Input<'_>, mut place: std::ops::Range<u64>) -> Result<()> {
        const PART: u64 = 1 << 16;
        if !place.is_empty() && self.run.start.is_some() {
            self.end_run(false)?;
        }
        while !place.is_empty() {
            let end = place.end.min(place.start + PART);
            let bytes = (end - place.start) as usize;
            self.writer
                .write_other(input.exactly(place.start, bytes, "what stands between frames")?)?;
            place.start = end;
        }
        Ok(())
    }

    fn add_good(&mut self, header: FrameHeader, data: Vec<u8>, place: (u64, i64, i64)) -> Result<()> {
        let is_first = self.model.is_none();
        if is_first {
            self.model = Some((header, data.clone()));
        }
        if self.run.start.is_some() {
            let kind = self.end_run(is_first && self.options.trim_start)?;
            if is_first && kind == ChangeKind::Removed {
                self.is_start_dropped = true;
                // The new file begins here, where nothing in front is expected.
                self.kept = MAX_BACK;
            }
        }
        if rewrite::back(header, &data) > self.kept {
            let (offset, time, duration) = place;
            self.note(ChangeKind::Silenced, offset, time, duration);
            self.write_silent_frame(header, &data, data.len())?;
        } else {
            self.write_frame(header, &data)?;
        }
        self.model = Some((header, data));
        Ok(())
    }

    fn write_frame(&mut self, header: FrameHeader, data: &[u8]) -> Result<()> {
        self.kept = MAX_BACK.min(self.kept + rewrite::sound_bytes(header, data));
        self.writer.write_frame(data)
    }

    fn write_silent_frame(&mut self, header: FrameHeader, data: &[u8], bytes: usize) -> Result<()> {
        let mut frame = std::mem::take(&mut self.frame);
        frame.clear();
        frame.extend_from_slice(data);
        frame.resize(bytes.max(data.len()), 0);
        rewrite::silence(header, &mut frame, self.decoder.trusts_checksums());
        let result = self.write_frame(header, &frame);
        self.frame = frame;
        result
    }

    /// Writes what takes the place of damaged pieces.
    fn end_run(&mut self, is_dropped: bool) -> Result<ChangeKind> {
        let Run {
            pieces,
            duration,
            start,
        } = std::mem::take(&mut self.run);
        let kind = match self.options.damaged_sound {
            _ if is_dropped => ChangeKind::Removed,
            DamagedSound::Remove => ChangeKind::Removed,
            _ if duration > self.silence_left => ChangeKind::Removed,
            DamagedSound::Silence => ChangeKind::Silenced,
            DamagedSound::Keep => ChangeKind::Kept,
        };
        if let Some((offset, time)) = start {
            self.note(kind, offset, time, duration);
        }
        if kind == ChangeKind::Removed {
            self.kept = 0;
            return Ok(kind);
        }
        self.silence_left -= duration;
        let Some((model, model_data)) = self.model.clone() else {
            return Ok(kind);
        };
        for piece in pieces {
            match piece {
                Piece::Missing(frames) => {
                    let mut empty = model_data.clone();
                    if let Some(sound) = empty.get_mut(FrameHeader::BYTES..) {
                        sound.fill(0);
                    }
                    for _ in 0..frames {
                        self.write_silent_frame(model, &empty, empty.len())?;
                    }
                    self.kept = 0;
                }
                Piece::Frame { header, data, .. } if kind == ChangeKind::Kept => self.write_frame(header, &data)?,
                Piece::Frame { header, data, bytes } => {
                    let (header, data) = with_channels_of(model, &model_data, header, data);
                    self.write_silent_frame(header, &data, bytes)?;
                }
            }
        }
        Ok(kind)
    }

    fn note(&mut self, kind: ChangeKind, offset: u64, time: i64, duration: i64) {
        let time_of = |ticks| self.track.time_base.to_time(ticks, self.track.sample_rate);
        self.changes.push(Change {
            time: Some(time_of(time)),
            duration: Some(time_of(duration)),
            ..Change::new(kind, Some(offset))
        });
    }

    /// What the encoder added to the sound that is in the new file.
    fn gapless(&self, description: &Description) -> Option<Gapless> {
        let old = description.gapless?;
        let has_end = !self.is_end_dropped && description.frames.map(u64::from) == Some(self.frames);
        Some(Gapless {
            delay: if self.is_start_dropped { 0 } else { old.delay },
            padding: if has_end { old.padding } else { Gapless::NO_PADDING },
        })
    }
}

/// A damaged frame with another number of channels than its neighbour has a wrong header.
fn with_channels_of(
    model: FrameHeader,
    model_data: &[u8],
    header: FrameHeader,
    mut data: Vec<u8>,
) -> (FrameHeader, Vec<u8>) {
    const MODE: usize = 3;
    if header.channel_count() != model.channel_count()
        && let (Some(to), Some(from)) = (data.get_mut(MODE), model_data.get(MODE))
    {
        *to = *from;
    }
    (FrameHeader::parse(&data).unwrap_or(header), data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_announced_number_of_frames_corrects_all_gaps() {
        for (mut gaps, total, expected) in [
            (vec![1], 5, vec![5]),
            (vec![1, 2], 6, vec![3, 3]),
            (vec![2, 2], 5, vec![3, 2]),
            (vec![1, 2], 1, vec![0, 1]),
            (vec![], 3, vec![]),
        ] {
            correct(&mut gaps, total);
            assert_eq!(gaps, expected);
        }
    }
}
