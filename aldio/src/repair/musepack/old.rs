//! Musepack 7, whose frames follow each other at any bit. A frame is known by its content ending where its length says, so behind damage the next one is looked for bit by bit.

use std::ops::Range;

use crate::{
    codecs::musepack::{
        header::{DELAY, FRAME_SAMPLES},
        rewrite7::{Frames7, silent_frame},
    },
    containers::musepack::stream7::{
        FIRST_FRAME, LAST_SAMPLES_BITS, LENGTH_BITS, Stream7, WORD_BITS, WORD_BYTES, Writer7,
    },
    control::Control,
    error::{Error, ErrorKind, Result},
    input::Input,
    media::Track,
    output::Output,
    repair::{Change, ChangeKind, Changes, DamagedSound, RepairOptions, run::Run},
    samples::time_to_samples,
};

/// Fewer bits than this behind a frame are no other one: the samples of the last frame and what fills a word.
const MOST_END_BITS: u64 = LAST_SAMPLES_BITS + WORD_BITS;

/// All places are bits of the file.
enum Piece {
    /// Whole frames without anything between them.
    Whole { place: Range<u64>, frames: u64 },
    /// A frame with a wrong length in front.
    Mended(Range<u64>),
    /// Its length leads to the next frame, but its content makes no sense.
    Damaged(Range<u64>),
    /// Nobody knows where frames are.
    Gap(Range<u64>),
    /// From here on words begin later by so many bytes.
    Shift(u64),
}

enum End {
    AllFrames,
    /// Without the frame behind the last counted one, which old programs may have left out.
    WithoutLast,
    /// Nothing more was found from here on.
    Lost(u64),
}

struct Search<'a, 's> {
    stream: &'a mut Stream7,
    input: &'a mut Input<'s>,
    frames: Frames7,
}

impl Search<'_, '_> {
    /// End of a whole frame that may lie here.
    fn match_at(&mut self, place: u64) -> Result<Option<u64>> {
        if place + LENGTH_BITS > self.stream.end {
            return Ok(None);
        }
        let (data, skip) = self.stream.data_at(self.input, place)?;
        let found = self.frames.matches(data, skip);
        Ok(found
            .map(|bits| place + bits as u64)
            .filter(|&end| end <= self.stream.end))
    }

    /// Whether the sound goes on or ends behind a frame.
    fn goes_on_at(&mut self, place: u64) -> Result<bool> {
        Ok(self.stream.end.saturating_sub(place) < MOST_END_BITS
            || self.match_at(place)?.is_some()
            || self.match_at(place + LAST_SAMPLES_BITS)?.is_some())
    }

    /// The first of two frames that follow each other, or the last one. As the number of missing bytes may be any, words are tried at all bytes, a part of the file after the other.
    fn find(&mut self, start: u64, control: &Control) -> Result<Option<u64>> {
        const PART_BITS: u64 = 1 << 17;
        let shift = self.stream.shift();
        let mut from = start;
        while from < self.stream.end {
            for other in 0..WORD_BYTES {
                self.stream.set_shift((shift + other) % WORD_BYTES);
                if let Some(place) = self.find_within(from..from + PART_BITS, control)? {
                    return Ok(Some(place));
                }
            }
            self.stream.set_shift(shift);
            from += PART_BITS;
        }
        Ok(None)
    }

    fn find_within(&mut self, places: Range<u64>, control: &Control) -> Result<Option<u64>> {
        for (step, place) in places.enumerate() {
            control.cancel.check_step(step)?;
            if let Some(end) = self.match_at(place)?
                && self.goes_on_at(end)?
            {
                return Ok(Some(place));
            }
        }
        Ok(None)
    }

    fn pieces(&mut self, control: &Control) -> Result<(Vec<Piece>, End)> {
        let header = self.stream.header;
        let (all, size) = (header.all_frames(), self.input.size());
        let mut pieces = Vec::new();
        let mut place = FIRST_FRAME;
        let mut count = 0;
        let mut has_gap = false;
        while count < all {
            control.cancel.check_step(count as usize)?;
            control.report(self.stream.offset_of(place), size);
            if !has_gap && count == header.frames {
                place += LAST_SAMPLES_BITS;
                if self.stream.is_at_fill(self.input, place)? {
                    return Ok((pieces, End::WithoutLast));
                }
            }
            let file_end = self.stream.end;
            if has_gap && file_end.saturating_sub(place) < MOST_END_BITS {
                return Ok((pieces, End::AllFrames));
            }
            if place + LENGTH_BITS > file_end {
                return Ok((pieces, End::Lost(place)));
            }
            let (data, skip) = self.stream.data_at(self.input, place)?;
            let ends = self.frames.read(data, skip);
            if let Some(bits) = ends.whole()
                && place + bits as u64 <= file_end
            {
                let end = place + bits as u64;
                match pieces.last_mut() {
                    Some(Piece::Whole { place: before, frames }) if before.end == place => {
                        before.end = end;
                        *frames += 1;
                    }
                    _ => pieces.push(Piece::Whole {
                        place: place..end,
                        frames: 1,
                    }),
                }
                count += 1;
                place = end;
                continue;
            }
            // How many frames are missing is not known, so this may be the one behind the last counted.
            if has_gap
                && let Some(end) = self.match_at(place + LAST_SAMPLES_BITS)?
                && file_end - end < WORD_BITS
            {
                pieces.push(Piece::Whole {
                    place: place + LAST_SAMPLES_BITS..end,
                    frames: 1,
                });
                return Ok((pieces, End::AllFrames));
            }
            let told = place + ends.told as u64;
            let found = ends.found.map(|bits| place + bits as u64);
            if told <= file_end && self.goes_on_at(told)? {
                pieces.push(Piece::Damaged(place..told));
                place = told;
                count += 1;
                continue;
            }
            if let Some(end) = found
                && end <= file_end
                && self.goes_on_at(end)?
            {
                pieces.push(Piece::Mended(place..end));
                place = end;
                count += 1;
                continue;
            }
            let shift = self.stream.shift();
            if let Some(next) = self.find(place + 1, control)? {
                pieces.push(Piece::Gap(place..next));
                if self.stream.shift() != shift {
                    pieces.push(Piece::Shift(self.stream.shift()));
                }
                place = next;
                has_gap = true;
            } else {
                return Ok((pieces, End::Lost(place)));
            }
        }
        Ok((pieces, End::AllFrames))
    }
}

/// Frames of the new file.
enum Part {
    /// Frames of the old one, with the place of the first.
    Copied {
        shift: u64,
        place: u64,
        frames: u64,
    },
    /// One frame, whose length does not have to be the one in front of it.
    Apart {
        shift: u64,
        place: Range<u64>,
    },
    Silent(u64),
}

struct Plan<'o> {
    options: &'o RepairOptions,
    changes: &'o mut Changes,
    track: Track,
    parts: Vec<Part>,
    /// Frames in `parts`.
    kept: u64,
    run: Run,
    lost: Vec<(Part, u64)>,
    /// Number of the next frame in the old file.
    next: u64,
    silence_left: i64,
    has_good_frame: bool,
}

impl Plan<'_> {
    fn add(&mut self, part: Part, frames: u64) {
        self.end_run(!self.has_good_frame && self.options.trim_start);
        self.has_good_frame = true;
        self.parts.push(part);
        self.kept += frames;
        self.next += frames;
    }

    fn lose(&mut self, offset: u64, part: Part, frames: u64) {
        let time = (self.next * FRAME_SAMPLES).cast_signed() - DELAY.cast_signed();
        self.run.add(offset, time, (frames * FRAME_SAMPLES).cast_signed(), &[]);
        self.lost.push((part, frames));
        self.next += frames;
    }

    /// Decides what takes the place of damaged frames.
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
        if kind == ChangeKind::Removed {
            return;
        }
        self.silence_left -= run.duration;
        for (part, frames) in lost {
            self.parts.push(part);
            self.kept += frames;
        }
    }
}

/// How many of the missing frames were in each gap, by the room that it takes. When the end of the file is lost as well, gaps only have as many as usual ones need.
fn shares(pieces: &[Piece], missing: u64, end: &End) -> Vec<u64> {
    let (mut whole_bits, mut whole_frames, mut gap_bits) = (0, 0, 0);
    for piece in pieces {
        match piece {
            Piece::Whole { place, frames } => {
                whole_bits += place.end - place.start;
                whole_frames += frames;
            }
            Piece::Gap(place) => gap_bits += place.end - place.start,
            Piece::Mended(_) | Piece::Damaged(_) | Piece::Shift(_) => {}
        }
    }
    let usual = |bits: u64| {
        let whole_bits = u128::from(whole_bits.max(1));
        (u128::from(bits) * u128::from(whole_frames) + whole_bits / 2) / whole_bits
    };
    let within = |bits: u64| {
        let frames = match end {
            End::Lost(_) => usual(bits).min(missing.into()),
            _ => u128::from(missing) * u128::from(bits) / u128::from(gap_bits.max(1)),
        };
        u64::try_from(frames).unwrap_or(missing)
    };
    let mut bits = 0;
    let mut given = 0;
    let gaps = pieces.iter().filter_map(|piece| match piece {
        Piece::Gap(place) => Some(place.end - place.start),
        _ => None,
    });
    gaps.map(|gap| {
        bits += gap;
        let share = within(bits) - given;
        given += share;
        share
    })
    .collect()
}

/// `start` is the place of the magic, `end` that of tags behind the sound. The options are those of both passes over the file.
pub(super) fn write(
    mut input: Input<'_>,
    (start, end): (u64, u64),
    out: Output<'_>,
    (first_pass, options): (&RepairOptions, &RepairOptions),
    changes: &mut Changes,
) -> Result<()> {
    let mut stream = Stream7::read(&mut input, start, end)?;
    let header = stream.header;
    let all = header.all_frames();
    let mut search = Search {
        frames: Frames7::new(&header)?,
        stream: &mut stream,
        input: &mut input,
    };
    let (pieces, file_end) = search.pieces(&first_pass.control)?;
    let present = pieces.iter().map(|piece| match piece {
        Piece::Whole { frames, .. } => *frames,
        Piece::Mended(_) | Piece::Damaged(_) => 1,
        Piece::Gap(_) | Piece::Shift(_) => 0,
    });
    let missing = all.saturating_sub(present.sum());
    let mut shares = shares(&pieces, missing, &file_end).into_iter();

    let track = stream.track();
    let limit = time_to_samples(options.control.limits.max_silence, track.sample_rate);
    let mut plan = Plan {
        options,
        changes,
        track,
        parts: Vec::new(),
        kept: 0,
        run: Run::default(),
        lost: Vec::new(),
        next: 0,
        silence_left: i64::try_from(limit).unwrap_or(i64::MAX),
        has_good_frame: false,
    };
    stream.set_shift(0);
    for piece in pieces {
        let shift = stream.shift();
        match piece {
            Piece::Shift(shift) => stream.set_shift(shift),
            Piece::Whole { place, frames } => {
                let place = place.start;
                plan.add(Part::Copied { shift, place, frames }, frames);
            }
            Piece::Mended(place) => {
                let offset = stream.offset_of(place.start);
                plan.add(Part::Apart { shift, place }, 1);
                plan.changes.push(Change::new(ChangeKind::SizesCorrected, Some(offset)));
            }
            Piece::Damaged(place) => {
                let offset = stream.offset_of(place.start);
                let part = if options.damaged_sound == DamagedSound::Keep {
                    Part::Apart { shift, place }
                } else {
                    Part::Silent(1)
                };
                plan.lose(offset, part, 1);
            }
            Piece::Gap(place) => {
                let offset = stream.offset_of(place.start);
                match shares.next() {
                    Some(frames @ 1..) => plan.lose(offset, Part::Silent(frames), frames),
                    _ => plan
                        .changes
                        .push(Change::new(ChangeKind::ForeignBytesRemoved, Some(offset))),
                }
            }
        }
    }
    if !plan.has_good_frame {
        return Err(Error::new(ErrorKind::Damaged, "no frame of the file is whole"));
    }
    plan.end_run(options.trim_end);
    let left = all.saturating_sub(plan.next);
    match file_end {
        End::WithoutLast => {
            plan.parts.push(Part::Silent(left));
            plan.kept += left;
        }
        // A file that ends too early is not filled up.
        End::Lost(place) if left > 0 => {
            plan.lose(stream.offset_of(place), Part::Silent(left), left);
            plan.end_run(true);
        }
        End::Lost(_) | End::AllFrames => {}
    }
    let Plan {
        parts, kept, changes, ..
    } = plan;
    if changes.count() == 0 {
        changes.push(Change::new(ChangeKind::SizesCorrected, Some(start)));
    }

    drop(options.pass(&mut input, 1, 2));
    let samples = header.last_samples.map(|_| {
        let removed = all.saturating_sub(kept).saturating_mul(FRAME_SAMPLES);
        header.samples().saturating_sub(removed).max(1)
    });
    let mut writer = Writer7::begin(out, &stream, kept, samples)?;
    let (silence, silence_bits) = silent_frame(header.form);
    let copy = |stream: &mut Stream7, input: &mut Input<'_>, writer: &mut Writer7<'_>, place: Range<u64>| {
        let (data, skip) = stream.data_at(input, place.start + LENGTH_BITS)?;
        writer.frame(data, skip, (place.end - place.start - LENGTH_BITS) as usize)
    };
    for part in parts {
        match part {
            Part::Copied {
                shift,
                mut place,
                frames,
            } => {
                stream.set_shift(shift);
                for index in 0..frames {
                    options.control.cancel.check_step(index as usize)?;
                    let Some(end) = stream.end_of_frame(&mut input, place)? else {
                        break;
                    };
                    copy(&mut stream, &mut input, &mut writer, place..end)?;
                    place = end;
                }
            }
            Part::Apart { shift, place } => {
                stream.set_shift(shift);
                copy(&mut stream, &mut input, &mut writer, place)?;
            }
            Part::Silent(frames) => {
                for index in 0..frames {
                    options.control.cancel.check_step(index as usize)?;
                    writer.frame(&silence, 0, silence_bits)?;
                }
            }
        }
    }
    let mut out = writer.finish()?;
    let size = input.size();
    out.copy(&mut input, end..size)?;
    out.flush()
}
