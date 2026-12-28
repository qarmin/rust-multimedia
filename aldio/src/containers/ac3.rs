//! Files of nothing but frames of AC-3 and E-AC-3.

use alloc::{boxed::Box, vec::Vec};

use super::{
    ContainerFormat, Demuxer, foreign_tags,
    format::DETECT_BYTES,
    framed::{Extent, FramedDemuxer, Start, Syntax, Walker},
    swapped::{self, Swapped},
};
use crate::{
    codecs::ac3::{
        header::{FrameHeader, Group, SYNC},
        is_checksum_right,
    },
    error::{Error, Result},
    input::Input,
    media::{Codec, TimeBase, Track, TrackLabel},
    problem::Problems,
    samples::SampleFormat,
};

/// Frames that have to follow each other when a file is recognized.
const SURE_FRAMES: usize = 3;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Ac3Syntax;

impl Syntax for Ac3Syntax {
    type Header = Group;

    const HEADER_BYTES: usize = FrameHeader::BYTES;
    const LOOK_BYTES: usize = Group::MOST_BYTES;
    const SYNC: u8 = SYNC[0];
    const MAX_FRAME_BYTES: usize = Group::MOST_BYTES;

    fn parse(&self, data: &[u8]) -> Option<Group> {
        Group::parse(data)
    }

    fn bytes(&self, group: &Group) -> usize {
        group.bytes
    }

    fn samples(&self, group: &Group) -> u32 {
        group.first.samples() as u32
    }

    fn sample_rate(&self, group: &Group) -> u32 {
        group.first.sample_rate
    }

    fn is_same_stream(&self, first: &Group, second: &Group) -> bool {
        first.is_same_stream(second)
    }

    fn track(&self, group: &Group) -> Track {
        let sample_rate = group.first.sample_rate;
        Track {
            id: 0,
            codec: if group.first.is_enhanced {
                Codec::Eac3
            } else {
                Codec::Ac3
            },
            sample_rate,
            channels: group.channels(),
            sample_format: SampleFormat::F32,
            time_base: TimeBase::of_samples(sample_rate),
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
    memchr::memmem::find_iter(data, &SYNC).find(|&start| {
        let mut data = data.get(start..).unwrap_or_default();
        let Some(first) = Group::parse(data) else {
            return false;
        };
        if start == 0 && data.get(..first.first.bytes).is_some_and(is_checksum_right) {
            return true;
        }
        for count in 0..SURE_FRAMES {
            let Some(group) = Group::parse(data).filter(|group| group.is_same_stream(&first)) else {
                // A short file may have fewer of them when it begins with one, and frames may be longer than what is looked at.
                let is_end = data.len() < FrameHeader::BYTES;
                return is_end
                    && if is_all {
                        count > 0 && start == 0
                    } else {
                        count > 1 || start == 0
                    };
            };
            data = data.get(group.bytes..).unwrap_or_default();
        }
        true
    })
}

/// The start of a file whose words of 16 bits have the other order of bytes, in the usual one.
pub(super) fn in_usual_order(data: &[u8]) -> Option<Vec<u8>> {
    swapped::in_usual_order(data, &SYNC, find_start)
}

pub(crate) type Ac3Demuxer<'a> = FramedDemuxer<'a, Ac3Syntax>;

pub(super) fn open<'a>(input: Input<'a>, offset: u64) -> Result<Box<dyn Demuxer + 'a>> {
    Ok(Box::new(open_ac3(input, offset)?))
}

pub(crate) fn open_ac3(mut input: Input<'_>, offset: u64) -> Result<Ac3Demuxer<'_>> {
    let tail = foreign_tags::trailing_start(&mut input)?;
    let data = input.up_to(offset, DETECT_BYTES)?;
    if find_start(data).is_none() && in_usual_order(data).is_some() {
        input = Swapped::input(input, offset..tail);
    }
    let data = input.up_to(offset, DETECT_BYTES + Group::MOST_BYTES)?;
    let nothing = || Error::damaged("no frame was found", offset);
    let place = find_start(data.get(..DETECT_BYTES).unwrap_or(data)).ok_or_else(nothing)?;
    let found = data.get(place..).and_then(Group::parse).ok_or_else(nothing)?;
    let Start {
        place, header: first, ..
    } = Start::new(&Ac3Syntax, data, place, found);
    let start = offset + place as u64;
    let end = tail.max(start);
    let walker = Walker::new(Ac3Syntax, first, end);
    let format = if first.first.is_enhanced {
        ContainerFormat::Eac3
    } else {
        ContainerFormat::Ac3
    };
    FramedDemuxer::new(
        input,
        (format, walker),
        (start, first),
        Extent::default(),
        Problems::default(),
    )
}
