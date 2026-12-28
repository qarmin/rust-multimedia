//! Files of AAC whose frames have headers of ADTS.

use alloc::{boxed::Box, vec::Vec};

use super::{
    ContainerFormat, Demuxer,
    correction::correct_tracks,
    foreign_tags,
    format::DETECT_BYTES,
    framed::{Extent, FramedDemuxer, Start, Syntax, Walker},
    replication::correct,
};
use crate::{
    codecs::aac::{self, adts::AdtsHeader},
    error::{Error, Result},
    input::Input,
    media::{Codec, TimeBase, Track, TrackLabel},
    problem::Problems,
    samples::SampleFormat,
};

/// Frames that have to follow each other when a file is recognized.
const SURE_FRAMES: usize = 3;

#[derive(Debug, Clone, Copy)]
pub(crate) struct AdtsSyntax;

impl Syntax for AdtsSyntax {
    type Header = AdtsHeader;

    const HEADER_BYTES: usize = AdtsHeader::BYTES;
    const SYNC: u8 = 0xff;
    const MAX_FRAME_BYTES: usize = 1 << 13;

    fn parse(&self, data: &[u8]) -> Option<AdtsHeader> {
        AdtsHeader::parse(data)
    }

    fn bytes(&self, header: &AdtsHeader) -> usize {
        header.frame_bytes()
    }

    fn samples(&self, header: &AdtsHeader) -> u32 {
        header.samples()
    }

    fn sample_rate(&self, header: &AdtsHeader) -> u32 {
        header.sample_rate()
    }

    fn is_same_stream(&self, first: &AdtsHeader, second: &AdtsHeader) -> bool {
        first.is_same_stream(*second)
    }

    fn track(&self, header: &AdtsHeader) -> Track {
        Track {
            id: 0,
            codec: Codec::Aac,
            sample_rate: header.sample_rate(),
            channels: header.channels(),
            sample_format: SampleFormat::F32,
            time_base: TimeBase::of_samples(header.sample_rate()),
            samples: None,
            label: TrackLabel::NONE,
            coded_bytes: None,
            codec_config: Vec::new(),
        }
    }

    fn correct(&self, track: &mut Track, frame: &[u8], before: &Track) {
        if let Some((channels, config)) = aac::start_of_adts(frame) {
            (track.channels, track.codec_config) = (channels, config.to_vec());
        }
        correct(track, frame, before);
    }
}

/// Whether a header of ADTS stands there, for containers that do not tell it.
#[cfg(feature = "wav")]
pub(super) fn begins_at(input: &mut Input<'_>, offset: u64) -> Result<bool> {
    Ok(AdtsHeader::parse(input.up_to(offset, AdtsHeader::BYTES)?).is_some())
}

/// Finds the first of several frames that follow each other; `data` is the start of a file. A file may begin inside of a frame, or with zeros.
pub(super) fn find_start(data: &[u8]) -> Option<usize> {
    let is_all = data.len() < DETECT_BYTES;
    let all = data.get(..DETECT_BYTES).unwrap_or(data);
    memchr::memchr_iter(AdtsSyntax::SYNC, all).find(|&start| {
        let mut data = all.get(start..).unwrap_or_default();
        let Some(first) = AdtsHeader::parse(data) else {
            return false;
        };
        for count in 0..SURE_FRAMES {
            let Some(header) = AdtsHeader::parse(data).filter(|header| header.is_same_stream(first)) else {
                // A short file may have fewer of them when it begins with one, and frames may be longer than what is looked at.
                let is_end = data.len() < AdtsHeader::BYTES;
                return is_end && if is_all { count > 0 && start == 0 } else { count > 1 };
            };
            data = data.get(header.frame_bytes()..).unwrap_or_default();
        }
        true
    })
}

pub(crate) type AdtsDemuxer<'a> = FramedDemuxer<'a, AdtsSyntax>;

pub(super) fn open<'a>(input: Input<'a>, offset: u64) -> Result<Box<dyn Demuxer + 'a>> {
    Ok(Box::new(open_adts(input, offset)?))
}

pub(crate) fn open_adts(mut input: Input<'_>, offset: u64) -> Result<AdtsDemuxer<'_>> {
    let data = input.up_to(offset, DETECT_BYTES)?;
    let nothing = || Error::damaged("no frame was found", offset);
    let place = find_start(data).ok_or_else(nothing)?;
    let found = data.get(place..).and_then(AdtsHeader::parse).ok_or_else(nothing)?;
    let Start {
        place: start,
        header: first,
        mended,
    } = Start::new(&AdtsSyntax, data, place, found);
    let start = offset + start as u64;
    // Later frames do not have to repeat the list of the channels.
    let first_frame = match &mended {
        Some(frame) => frame,
        None => input.up_to(start, first.frame_bytes())?,
    };
    let described = aac::start_of_adts(first_frame).map(|(channels, config)| (channels, config.to_vec()));
    let end = foreign_tags::trailing_start(&mut input)?.max(start);
    let walker = Walker::new(AdtsSyntax, first, end);
    let format = (ContainerFormat::Adts, walker);
    let mut demuxer = FramedDemuxer::new(input, format, (start, first), Extent::default(), Problems::default())?;
    if let Some((channels, codec_config)) = described {
        let track = demuxer.track_mut();
        track.channels = channels;
        track.codec_config = codec_config;
    }
    correct_tracks(&mut demuxer)?;
    Ok(demuxer)
}
