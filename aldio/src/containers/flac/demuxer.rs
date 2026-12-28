use alloc::{borrow::Cow, boxed::Box, format};
use core::time::Duration;

use super::{
    frames::{self, Cutter, Expectation, Numbering},
    metadata::{MARKER, Metadata},
};
use crate::{
    codecs::flac::{FrameHeader, StreamFormat, StreamInfo, channel_layout},
    containers::{ContainerFormat, Demuxer, foreign_tags},
    error::{Error, Result},
    input::Input,
    media::{Codec, Packet, TimeBase, Track, TrackLabel, Trim},
    problem::{Problem, Problems},
    samples::{SampleFormat, samples_to_time},
};

const TRACK_ID: u32 = 0;
/// How far from the end the last frame is searched to learn the length of a stream that does not tell it.
const TAIL_BYTES: u64 = 1 << 18;

#[derive(Debug)]
pub(crate) struct FlacDemuxer<'a> {
    input: Input<'a>,
    tracks: [Track; 1],
    metadata: Metadata,
    stream: StreamInfo,
    numbering: Numbering,
    /// Place of the frames.
    start: u64,
    end: u64,
    /// Offset of the next frame.
    next: u64,
    /// Number of the first sample that should come next, unknown after a seek.
    expected: Option<u64>,
    /// Number of the sample at the time 0. Not 0 in pieces of a stream, and moved when the rate changes.
    origin: i64,
    first_origin: i64,
    /// The gap in front of the next frame has been reported.
    gap_is_known: bool,
    end_is_known: bool,
    cutter: Cutter,
    problems: Problems,
}

impl<'a> FlacDemuxer<'a> {
    /// `offset` is where the marker is, or the first frame of a stream without one.
    pub(crate) fn open(mut input: Input<'a>, offset: u64) -> Result<Self> {
        let mut problems = Problems::default();
        let has_marker = input.up_to(offset, MARKER.len())? == MARKER;
        let metadata = if has_marker {
            Metadata::read(&mut input, offset + MARKER.len() as u64, &mut problems)?
        } else {
            Metadata::none(offset)
        };
        if has_marker && metadata.stream.is_none() && problems.is_empty() {
            let error = Error::damaged("the description of the stream is missing", offset);
            problems.push(Problem::of_container(&error));
        }
        let end = foreign_tags::trailing_start(&mut input)?.max(metadata.end);

        let first = find_first(&mut input, &metadata, end, &mut problems)?;
        let (start, header) = first.unzip();
        let described = metadata.stream.map(|stream| stream.format);
        let format = described.or_else(|| header?.format(None));
        let stream = metadata
            .stream
            .or_else(|| Some(StreamInfo::of_frame(&header?, format?)));
        let Some(stream) = stream else {
            return Err(Error::damaged(
                "there is no frame that tells what the sound is",
                metadata.end,
            ));
        };
        let track = track_of(&stream, &metadata);
        let first_place = metadata.end;
        let mut demuxer = Self {
            input,
            tracks: [track],
            metadata,
            stream,
            numbering: Numbering {
                counts_samples: false,
                step: 1,
            },
            start: start.unwrap_or(end),
            end,
            next: start.unwrap_or(end),
            expected: Some(0),
            origin: 0,
            first_origin: 0,
            gap_is_known: start != Some(first_place),
            end_is_known: false,
            cutter: Cutter::default(),
            problems,
        };
        if let Some(header) = header {
            demuxer.look_at_first_frame(&header)?;
        }
        demuxer.tracks[0].coded_bytes = (demuxer.end < u64::MAX).then(|| demuxer.end - demuxer.start);
        Ok(demuxer)
    }

    pub(crate) fn add_problem(&mut self, problem: Problem) {
        self.problems.push(problem);
    }

    /// Learns how the frames are numbered and, unless the stream tells, how long it is.
    fn look_at_first_frame(&mut self, header: &FrameHeader) -> Result<()> {
        let block = match header.number {
            0 => header.block_size,
            _ => self.stream.max_block.max(header.block_size),
        };
        self.numbering = Numbering {
            counts_samples: header.counts_samples,
            step: u64::from(block),
        };
        if !header.counts_samples && header.number == 0 && self.stream.min_block != self.stream.max_block {
            // Before the strategy bit existed only different lengths showed that samples are counted.
            let place = (self.start, self.end);
            let expected = self.expectation();
            let bytes = self.cutter.frame_bytes(&mut self.input, place, header, &expected)?;
            let next = self.input.up_to(self.start + bytes as u64, FrameHeader::MAX_BYTES)?;
            if block > 1 && FrameHeader::parse(next).is_some_and(|next| next.number == u64::from(block)) {
                self.numbering.step = 1;
            }
        }
        if self.stream.samples.is_none() {
            let first = self.numbering.sample(header);
            self.origin = first.cast_signed();
            self.first_origin = self.origin;
            self.expected = Some(first);
            if self.end < u64::MAX {
                self.tracks[0].samples = self.last_sample()?.map(|last| last.saturating_sub(first));
            }
        }
        Ok(())
    }

    /// End of the last frame.
    fn last_sample(&mut self) -> Result<Option<u64>> {
        let expected = self.expectation();
        let from = self.end.saturating_sub(TAIL_BYTES).max(self.start);
        let last = frames::find_sample(&mut self.input, (from, self.end), u64::MAX, &expected)?;
        let header = FrameHeader::parse(self.input.up_to(last, FrameHeader::MAX_BYTES)?);
        Ok(header.map(|header| self.numbering.sample(&header) + u64::from(header.block_size)))
    }

    const fn expectation(&self) -> Expectation {
        Expectation {
            format: self.stream.format,
            numbering: self.numbering,
            total: self.stream.samples,
        }
    }

    fn is_complete(&self) -> bool {
        matches!((self.stream.samples, self.expected), (Some(total), Some(expected)) if expected >= total)
    }

    /// Notes at the end of the file what is missing.
    fn finish(&mut self) {
        if core::mem::replace(&mut self.end_is_known, true) {
            return;
        }
        let (Some(total), Some(expected)) = (self.stream.samples, self.expected) else {
            return;
        };
        let error = match total.checked_sub(expected) {
            Some(0) => return,
            Some(missing) => Error::truncated(format!("{missing} of {total} samples are missing"), self.end),
            None => Error::damaged("there are more samples than the stream describes", self.end),
        };
        let error = error.at_time(self.time_of(expected));
        self.problems.push(Problem::of_container(&error));
    }

    fn time_of(&self, sample: u64) -> Duration {
        let ticks = sample.cast_signed().saturating_sub(self.origin);
        samples_to_time(u64::try_from(ticks).unwrap_or(0), self.stream.format.sample_rate)
    }

    /// Goes to the next frame behind something that is none. `None` at the end of the sound.
    fn skip_damage(&mut self) -> Result<Option<Error>> {
        let expected = self.expectation();
        let offset = self.next;
        let after = self.expected.unwrap_or(0);
        let found = frames::find(&mut self.input, offset + 1, self.end, |header| {
            expected.fits(header) && expected.numbering.sample(header) >= after
        })?;
        self.end = self.end.min(self.input.size());
        self.next = found.map_or(self.end, |(offset, _)| offset);
        if found.is_none() && self.input.is_zeros(offset..self.end)? {
            return Ok(None);
        }
        self.gap_is_known = true;
        let error = Error::damaged("there is no frame where one should start", offset);
        Ok(Some(match self.expected {
            Some(sample) => error.at_time(self.time_of(sample)),
            None => error,
        }))
    }

    /// Notes missing frames and returns the time of a frame in ticks, unless it goes back.
    fn arrive(&mut self, header: &FrameHeader, offset: u64) -> Option<i64> {
        let sample = self.numbering.sample(header);
        let expected = self.expected.unwrap_or(sample);
        if sample > expected && !self.gap_is_known {
            let message = format!("{} samples are missing", sample - expected);
            let error = Error::truncated(message, offset).at_time(self.time_of(expected));
            self.problems.push(Problem::of_container(&error));
        }
        self.gap_is_known = false;
        let end = sample.max(expected).saturating_add(u64::from(header.block_size));
        self.expected = Some(end);
        (sample >= expected).then(|| sample.cast_signed().saturating_sub(self.origin))
    }

    /// Describes the track anew, with times that go on from the old ones.
    fn change_format(&mut self, header: &FrameHeader, format: StreamFormat) -> Track {
        let old_rate = self.stream.format.sample_rate;
        if format.sample_rate != old_rate {
            let sample = self.numbering.sample(header).cast_signed();
            let time = TimeBase::of_samples(old_rate).to_samples(sample - self.origin, format.sample_rate);
            self.origin = sample - time;
        }
        self.stream.format = format;
        let old = &self.tracks[0];
        let track = Track {
            samples: old.samples,
            label: old.label.clone(),
            coded_bytes: old.coded_bytes,
            ..track_of(&self.stream, &self.metadata)
        };
        self.tracks[0] = track.clone();
        track
    }
}

/// What a repair has to know besides the packets.
#[cfg(feature = "repair")]
impl<'a> FlacDemuxer<'a> {
    pub(crate) const fn input(&mut self) -> &mut Input<'a> {
        &mut self.input
    }

    pub(crate) const fn numbering(&self) -> Numbering {
        self.numbering
    }

    pub(crate) const fn format(&self) -> StreamFormat {
        self.stream.format
    }

    /// Number of the sample at the time 0.
    pub(crate) const fn first_sample(&self) -> u64 {
        self.first_origin.cast_unsigned()
    }

    /// The offsets between which the frames are.
    pub(crate) const fn frames(&self) -> core::ops::Range<u64> {
        self.start..self.end
    }

    /// The metadata blocks that can be copied, and whether these are all of them.
    pub(crate) fn blocks(&self) -> (&[super::metadata::Block], bool) {
        let blocks = self.metadata.trusted_blocks(self.start);
        (blocks, blocks.len() == self.metadata.blocks.len())
    }
}

/// Finds the first frame, which should be right behind the metadata.
fn find_first(
    input: &mut Input<'_>,
    metadata: &Metadata,
    end: u64,
    problems: &mut Problems,
) -> Result<Option<(u64, FrameHeader)>> {
    let format = metadata.stream.map(|stream| stream.format);
    let header = FrameHeader::parse(input.up_to(metadata.end, FrameHeader::MAX_BYTES)?);
    if let Some(header) = header.filter(|header| header.format(format).is_some()) {
        return Ok(Some((metadata.end, header)));
    }
    if metadata.end >= end {
        // Without samples there is no frame; `finish` notes when there should have been some.
        return Ok(None);
    }
    let error = Error::damaged("there is no frame behind the description of the file", metadata.end);
    problems.push(Problem::of_container(&error.at_time(Duration::ZERO)));
    let fits = |header: &FrameHeader| {
        let found = header.format(format);
        found.is_some() && format.is_none_or(|format| found == Some(format))
    };
    let is_first = |header: &FrameHeader| header.number == 0 && fits(header);
    match frames::find(input, metadata.search_start, end, is_first)? {
        Some(found) => Ok(Some(found)),
        None => frames::find(input, metadata.search_start, end, fits),
    }
}

fn track_of(stream: &StreamInfo, metadata: &Metadata) -> Track {
    let StreamFormat {
        sample_rate,
        channels,
        bits,
    } = stream.format;
    Track {
        id: TRACK_ID,
        codec: Codec::Flac,
        sample_rate,
        channels: metadata.channels(channel_layout(channels)),
        sample_format: SampleFormat::Int { bits },
        time_base: TimeBase::of_samples(sample_rate),
        samples: stream.samples,
        label: TrackLabel::NONE,
        coded_bytes: None,
        codec_config: stream.to_bytes().to_vec(),
    }
}

impl Demuxer for FlacDemuxer<'_> {
    fn format(&self) -> ContainerFormat {
        ContainerFormat::Flac
    }

    fn source_size(&self) -> u64 {
        self.input.size()
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        if self.end == u64::MAX {
            // Nothing but reading tells where a stream ends.
            self.input.up_to(self.next, FrameHeader::MAX_BYTES)?;
            self.end = self.input.size();
        }
        if self.next >= self.end {
            self.finish();
            return Ok(None);
        }
        let offset = self.next;
        let header = FrameHeader::parse(self.input.up_to(offset, FrameHeader::MAX_BYTES)?);
        let known = header.and_then(|header| Some((header, header.format(Some(self.stream.format))?)));
        let Some((header, format)) = known else {
            // What follows the last sample is of no interest, like in other decoders.
            let error = if self.is_complete() { None } else { self.skip_damage()? };
            return error.map_or_else(
                || {
                    self.next = self.end;
                    self.finish();
                    Ok(None)
                },
                Err,
            );
        };

        let new_track = (format != self.stream.format).then(|| Box::new(self.change_format(&header, format)));
        let expected = self.expectation();
        let place = (offset, self.end);
        let len = self.cutter.frame_bytes(&mut self.input, place, &header, &expected)?;
        let time = self.arrive(&header, offset);
        self.next = offset + len as u64;
        Ok(Some(Packet {
            track: TRACK_ID,
            offset,
            time,
            duration: Some(u64::from(header.block_size)),
            trim: Trim::default(),
            new_track,
            data: Cow::Borrowed(self.input.exactly(offset, len, "a frame")?),
        }))
    }

    fn seek(&mut self, _track: u32, time: i64) -> Result<()> {
        self.origin = self.first_origin;
        let sample = u64::try_from(time.saturating_add(self.origin)).unwrap_or(0);
        let expected = self.expectation();
        self.next = frames::find_sample(&mut self.input, (self.start, self.end), sample, &expected)?;
        self.expected = None;
        self.gap_is_known = false;
        Ok(())
    }

    fn take_problems(&mut self) -> Problems {
        core::mem::take(&mut self.problems)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        control::Control,
        crc::{Crc16, crc8},
        reader::{AudioReader, ReaderOptions},
        samples::Channels,
    };

    const BLOCK: u64 = 192;
    const RATE_8000: u8 = 4;
    const RATE_16000: u8 = 5;

    /// A frame of 192 samples with 16 bits that are all the same.
    fn frame(strategy: u8, number: u8, rate: u8, channels: u8) -> Vec<u8> {
        let mut data = vec![0xff, 0xf8 | strategy, 0x10 | rate, (channels - 1) << 4 | 0x8, number];
        data.push(crc8(&data));
        for channel in 0..channels {
            data.extend([0, 1, channel]);
        }
        data.extend(Crc16::of(&data).to_bytes());
        data
    }

    fn packets(file: &[u8]) -> Vec<(Option<i64>, usize, Option<u32>)> {
        let mut demuxer = FlacDemuxer::open(Input::new(Box::new(file), Control::default()), 0).unwrap();
        let mut found = Vec::new();
        while let Some(packet) = demuxer.next_packet().unwrap() {
            let rate = packet.new_track.map(|track| track.sample_rate);
            found.push((packet.time, packet.data.len(), rate));
        }
        assert!(demuxer.take_problems().is_empty());
        found
    }

    #[test]
    fn a_new_rate_goes_on_at_the_same_time() {
        let file = [
            frame(0, 0, RATE_8000, 1),
            frame(0, 1, RATE_8000, 1),
            frame(0, 2, RATE_16000, 2),
            frame(0, 3, RATE_16000, 2),
        ]
        .concat();
        let expected = [
            (Some(0), 11, None),
            (Some(192), 11, None),
            (Some(768), 14, Some(16_000)),
            (Some(960), 14, None),
        ];
        assert_eq!(packets(&file), expected);

        let mut reader = AudioReader::new(file.as_slice(), &ReaderOptions::default()).unwrap();
        let mut blocks = Vec::new();
        while let Some(block) = reader.next_native().unwrap() {
            let spec = block.samples.spec();
            blocks.push((block.position, spec.sample_rate, spec.channels));
        }
        let expected = [
            (0, 8000, Channels::MONO),
            (192, 8000, Channels::MONO),
            (768, 16_000, Channels::STEREO),
            (960, 16_000, Channels::STEREO),
        ];
        assert_eq!(blocks, expected);
        assert!(reader.problems().is_empty());
    }

    #[test]
    fn silence_for_a_damaged_frame_has_the_new_rate() {
        let mut damaged = frame(0, 1, RATE_16000, 2);
        *damaged.last_mut().unwrap() ^= 1;
        let file = [frame(0, 0, RATE_8000, 1), damaged, frame(0, 2, RATE_16000, 2)].concat();
        let mut reader = AudioReader::new(file.as_slice(), &ReaderOptions::default()).unwrap();
        let mut blocks = Vec::new();
        while let Some(block) = reader.next_native().unwrap() {
            blocks.push((block.position, block.samples.spec().sample_rate));
        }
        assert_eq!(blocks, [(0, 8000), (384, 16_000), (576, 16_000)]);
        assert!(!reader.problems().is_empty());
    }

    #[test]
    fn numbers_may_count_samples() {
        assert_eq!(packets(&frame(1, 5, RATE_8000, 1)), [(Some(0), 11, None)]);

        // From before the strategy bit: the lengths in the description differ.
        let info = StreamInfo {
            min_block: 16,
            max_block: BLOCK as u16,
            format: StreamFormat {
                sample_rate: 8000,
                channels: 1,
                bits: 16,
            },
            samples: Some(2 * BLOCK),
            md5: None,
        };
        let mut second = vec![0xff, 0xf8, 0x14, 0x08, 0xc3, 0x80];
        second.push(crc8(&second));
        second.extend([0, 1, 0]);
        second.extend(Crc16::of(&second).to_bytes());
        let header = [&MARKER[..], &[0x80, 0, 0, StreamInfo::BYTES as u8], &info.to_bytes()].concat();
        let old = [header, frame(0, 0, RATE_8000, 1), second].concat();
        assert_eq!(packets(&old), [(Some(0), 11, None), (Some(192), 12, None)]);
    }
}
