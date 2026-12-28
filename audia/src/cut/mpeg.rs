//! MPEG audio. Layer III gets a first frame that tells how much of both ends is not to be played.

use super::{
    Cut, CutOptions,
    select::{Piece, Sink, select},
};
use crate::{
    codecs::mpeg::{
        header::{FrameHeader, Layer},
        rewrite,
    },
    containers::{
        Demuxer,
        mpeg::{Gapless, MpegFile, MpegWriter},
    },
    error::{Error, Result},
    input::Input,
    output::Output,
    samples::time_to_samples,
};

/// The filter of 32 bands still hears so many samples of the frame before.
const FILTER_SAMPLES: u64 = 480;

/// Only the distance of two frames of the free format tells their length.
const LEAST_FREE_FRAMES: u64 = 2;

/// Whether a new file may begin with a frame that describes it when the old one does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NewDescription {
    Allowed,
    /// Players of WAV would play it as sound.
    #[cfg(feature = "wav")]
    Unusual,
    /// Nothing in a stream can be corrected afterwards, so the old one is left out as well.
    #[cfg(feature = "mpegts")]
    Never,
}

struct MpegSink<'w> {
    is_free: bool,
    writer: MpegWriter<'w>,
    /// Latest time of the first frame, in ticks, from which enough can be hidden.
    latest_first: i64,
    frames: u64,
    /// Bytes of sound in the new file, in which later frames may begin.
    sound_bytes: usize,
    /// Number of the frame behind the last one whose sound begins in front of the new file.
    whole_from: u64,
    has_silent_start: bool,
    first: Option<FrameHeader>,
}

impl Sink for MpegSink<'_> {
    fn most_hidden(&self) -> u32 {
        if self.writer.has_gapless() {
            Gapless::MOST_AT_START
        } else {
            0
        }
    }

    fn hides_end(&self) -> bool {
        self.writer.has_gapless()
    }

    fn least_packets(&self) -> u64 {
        if self.is_free { LEAST_FREE_FRAMES } else { 1 }
    }

    fn add(&mut self, piece: Piece<'_>) -> Result<()> {
        let mut frame = piece.data;
        let header = FrameHeader::parse(&frame);
        let header = header.ok_or_else(|| Error::damaged("the header of a frame is broken", piece.offset))?;
        if self.first.is_none() {
            self.first = Some(header);
            if self.writer.has_gapless() && piece.time > self.latest_first {
                // The description cannot name fewer samples than a decoder delays, so a silent frame is added to hide more.
                let mut silent = frame.to_vec();
                rewrite::silence(header, &mut silent, true);
                self.writer.write_frame(&silent)?;
                self.has_silent_start = true;
            }
        }
        self.frames += 1;
        if rewrite::back(header, &frame) > self.sound_bytes {
            // Its sound begins in frames that are gone, so every player would have to make something up.
            rewrite::silence(header, frame.to_mut(), true);
            self.whole_from = self.frames;
        }
        self.sound_bytes += rewrite::sound_bytes(header, &frame);
        self.writer.write_frame(&frame)
    }
}

impl MpegSink<'_> {
    /// Samples from the start of the first frame that are not those of the old file.
    fn unsettled(&self) -> u64 {
        let Some(first) = self.first else {
            return 0;
        };
        let samples = u64::from(first.samples());
        if first.layer != Layer::III {
            return FILTER_SAMPLES;
        }
        // Blocks overlap with the one before, and the filter needs a right one in front of it. Both are in one frame when it has two granules.
        let frames = if samples > u64::from(FrameHeader::GRANULE_SAMPLES) {
            1
        } else {
            2
        };
        (self.whole_from + frames) * samples
    }
}

pub(super) fn write(
    input: Input<'_>,
    start: u64,
    out: Output<'_>,
    options: &CutOptions,
    new_description: NewDescription,
) -> Result<Cut> {
    let mut file = MpegFile::open(input, start)?;
    let sound = file.sound.clone();
    let (sample_rate, time_base) = (file.demuxer.track().sample_rate, file.demuxer.track().time_base);
    let input = file.demuxer.input();
    let first = input.up_to(sound.start, FrameHeader::BYTES)?.to_vec();
    let old = file
        .description
        .as_ref()
        .map(|description| description.frame.as_slice());
    let start = i64::try_from(time_to_samples(options.start, sample_rate)).unwrap_or(i64::MAX);
    let latest_first = start.saturating_sub(Gapless::LEAST_AT_START.into());
    let mut sink = MpegSink {
        is_free: FrameHeader::parse(&first).is_some_and(FrameHeader::is_free_format),
        writer: match new_description {
            NewDescription::Allowed => MpegWriter::with_gapless(out, old, &first)?,
            #[cfg(feature = "wav")]
            NewDescription::Unusual => MpegWriter::new(out, old)?,
            #[cfg(feature = "mpegts")]
            NewDescription::Never => MpegWriter::new(out, None)?,
        },
        latest_first: time_base.ticks_of_samples(latest_first, sample_rate),
        frames: 0,
        sound_bytes: 0,
        whole_from: 0,
        has_silent_start: false,
        first: None,
    };
    let mut part = select(&mut file.demuxer, options, &mut sink)?;
    if part.packets < sink.least_packets() {
        return Err(Error::unsupported("cutting out a single frame of a free bit rate"));
    }
    if !part.is_from_start {
        part.unsettled = sink.unsettled().saturating_sub(part.hidden_at_start());
    }
    let silent = sink
        .first
        .filter(|_| sink.has_silent_start)
        .map_or(0, FrameHeader::samples);
    let gapless = Gapless::hiding(part.hidden_at_start() as u32 + silent, part.hidden_at_end() as u32);
    let mut out = sink.writer.finish(Some(gapless))?;
    let size = file.demuxer.source_size();
    out.copy(file.demuxer.input(), sound.end..size)?;
    out.flush()?;
    Ok(part.report())
}
