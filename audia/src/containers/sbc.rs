//! Files of nothing but frames of SBC, the codec of Bluetooth, also with what it puts around those of speech.

use alloc::{boxed::Box, vec::Vec};

use super::{
    ContainerFormat, Demuxer, foreign_tags,
    format::DETECT_BYTES,
    framed::{Extent, FramedDemuxer, Syntax, Walker},
};
use crate::{
    codecs::sbc::header::{AIR_SYNC, FrameHeader, SPEECH_SYNC, SYNC},
    error::{Error, Result},
    input::Input,
    media::{Codec, TimeBase, Track, TrackLabel},
    problem::Problems,
    samples::SampleFormat,
};

/// Frames that have to follow each other at the start of a file.
const SURE_FRAMES: usize = 3;
/// The same behind other bytes. Recordings of what Bluetooth sends hold a few frames in each of their packets, up to 15, and are no files of SBC.
const SURE_FRAMES_BEHIND: usize = 16;

/// The first byte and that with the format.
const KIND_BYTES: usize = 2;

#[derive(Debug, Clone, Copy)]
pub(crate) struct SbcSyntax {
    /// First byte of the frames.
    sync: u8,
}

impl Syntax for SbcSyntax {
    type Header = FrameHeader;

    const HEADER_BYTES: usize = FrameHeader::MOST_BYTES;
    const SYNC: u8 = SYNC;
    const MAX_FRAME_BYTES: usize = FrameHeader::MOST_FRAME_BYTES;

    fn sync(&self) -> u8 {
        self.sync
    }

    fn parse(&self, data: &[u8]) -> Option<FrameHeader> {
        FrameHeader::parse(data)
    }

    fn bytes(&self, header: &FrameHeader) -> usize {
        header.frame_bytes()
    }

    fn samples(&self, header: &FrameHeader) -> u32 {
        header.samples() as u32
    }

    fn sample_rate(&self, header: &FrameHeader) -> u32 {
        header.sample_rate
    }

    fn is_same_stream(&self, first: &FrameHeader, second: &FrameHeader) -> bool {
        first.is_same_stream(second)
    }

    fn missing(&self, before: &FrameHeader, after: &FrameHeader, guess: u64) -> u64 {
        before.missing_until(after, guess)
    }

    fn track(&self, header: &FrameHeader) -> Track {
        Track {
            id: 0,
            codec: Codec::Sbc,
            sample_rate: header.sample_rate,
            channels: header.channels(),
            sample_format: SampleFormat::F32,
            time_base: TimeBase::of_samples(header.sample_rate),
            samples: None,
            label: TrackLabel::NONE,
            coded_bytes: None,
            codec_config: Vec::new(),
        }
    }
}

/// Finds the first of several frames that follow each other; `data` is the start of a file, which may begin inside of a frame.
pub(super) fn find_start(data: &[u8]) -> Option<usize> {
    let is_all = data.len() < DETECT_BYTES;
    let starts = data.get(..FrameHeader::MOST_FRAME_BYTES).unwrap_or(data);
    memchr::memchr3_iter(SYNC, SPEECH_SYNC, AIR_SYNC, starts).find(|&start| {
        let mut data = data.get(start..).unwrap_or_default();
        let Some(first) = FrameHeader::parse(data) else {
            return false;
        };
        let wanted = if start == 0 { SURE_FRAMES } else { SURE_FRAMES_BEHIND };
        for _ in 0..wanted {
            let Some(header) = FrameHeader::parse(data).filter(|header| header.is_same_stream(&first)) else {
                // A short file may have fewer of them.
                return is_all && data.is_empty() && start == 0;
            };
            data = data.get(header.frame_bytes()..).unwrap_or_default();
        }
        true
    })
}

pub(super) fn open<'a>(input: Input<'a>, offset: u64) -> Result<Box<dyn Demuxer + 'a>> {
    Ok(Box::new(open_sbc(input, offset)?))
}

pub(crate) fn open_sbc(mut input: Input<'_>, offset: u64) -> Result<FramedDemuxer<'_, SbcSyntax>> {
    let data = input.up_to(offset, DETECT_BYTES)?;
    let nothing = || Error::damaged("no frame was found", offset);
    let mut place = find_start(data).ok_or_else(nothing)?;
    let first = data.get(place..).and_then(FrameHeader::parse).ok_or_else(nothing)?;
    // A cut file begins anywhere, but the start of a frame of the same kind had a place in time.
    if data.get(..KIND_BYTES) == data.get(place..place + KIND_BYTES) {
        place = 0;
    }
    let start = offset + place as u64;
    let end = foreign_tags::trailing_start(&mut input)?.max(start);
    let format = (
        ContainerFormat::Sbc,
        Walker::new(SbcSyntax { sync: first.sync }, first, end),
    );
    FramedDemuxer::new(input, format, (start, first), Extent::default(), Problems::default())
}
