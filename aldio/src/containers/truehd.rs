//! Files of nothing but units of Dolby TrueHD or MLP. A packet has all units from one start of the decoder to the next.

use alloc::{boxed::Box, vec::Vec};

use super::{
    ContainerFormat, Demuxer, foreign_tags,
    framed::{Extent, FramedDemuxer, Syntax, Walker},
};
use crate::{
    codecs::truehd::{Group, MajorSync, UNIT_HEADER_BYTES, is_followed},
    error::{Error, Result},
    input::Input,
    media::{Codec, TimeBase, Track, TrackLabel},
    problem::Problems,
    samples::SampleFormat,
};

#[derive(Debug, Clone, Copy)]
pub(crate) struct TrueHdSyntax;

impl Syntax for TrueHdSyntax {
    type Header = Group;

    const HEADER_BYTES: usize = Group::HEADER_BYTES;
    const LOOK_BYTES: usize = Self::MAX_FRAME_BYTES;
    const SYNC: u8 = Group::SYNC_BYTE;
    const SYNC_PLACE: usize = UNIT_HEADER_BYTES;
    const MAX_FRAME_BYTES: usize = Group::MOST_BYTES;
    const USUAL_BYTES: usize = 1 << 16;

    fn parse(&self, data: &[u8]) -> Option<Group> {
        Group::parse(data)
    }

    /// Damage behind a good major sync hides nothing.
    fn may_have_wrong_byte(&self, data: &[u8]) -> bool {
        MajorSync::parse(data).is_none()
    }

    fn bytes(&self, group: &Group) -> usize {
        group.bytes
    }

    fn samples(&self, group: &Group) -> u32 {
        group.samples
    }

    fn sample_rate(&self, group: &Group) -> u32 {
        group.sync.sample_rate
    }

    fn is_same_stream(&self, first: &Group, second: &Group) -> bool {
        first.sync.is_same_stream(&second.sync)
    }

    fn missing(&self, before: &Group, after: &Group, guess: u64) -> u64 {
        let samples = u64::from(before.samples_up_to(after));
        let usual = u64::from(before.samples.max(1));
        // The numbers of the samples begin again and again, so they cannot tell a long gap.
        if samples > 0 && guess * usual < u64::from(u16::MAX) {
            samples.div_ceil(usual)
        } else {
            guess
        }
    }

    fn track(&self, group: &Group) -> Track {
        let sync = &group.sync;
        Track {
            id: 0,
            codec: if sync.is_mlp { Codec::Mlp } else { Codec::TrueHd },
            sample_rate: sync.sample_rate,
            channels: sync.channels(),
            sample_format: SampleFormat::Int { bits: sync.bits },
            time_base: TimeBase::of_samples(sync.sample_rate),
            samples: None,
            label: TrackLabel::NONE,
            coded_bytes: None,
            codec_config: Vec::new(),
        }
    }
}

/// Finds the first unit where a decoder can start; `data` is the start of a file. The major sync is long and has a checksum, but in a container without its start something else stands behind every unit.
pub(super) fn find_start(data: &[u8]) -> Option<usize> {
    let starts = memchr::memchr_iter(Group::SYNC_BYTE, data);
    let mut starts = starts.filter_map(|place| place.checked_sub(UNIT_HEADER_BYTES));
    starts.find(|&start| {
        let data = data.get(start..).unwrap_or_default();
        Group::parse(data).is_some() && (start == 0 || is_followed(data))
    })
}

pub(super) fn open<'a>(input: Input<'a>, offset: u64) -> Result<Box<dyn Demuxer + 'a>> {
    Ok(Box::new(open_truehd(input, offset)?))
}

pub(crate) fn open_truehd(mut input: Input<'_>, offset: u64) -> Result<FramedDemuxer<'_, TrueHdSyntax>> {
    let data = input.up_to(offset, Group::MOST_BYTES + Group::HEADER_BYTES)?;
    let nothing = || Error::damaged("no unit was found where a decoder can start", offset);
    let place = find_start(data).ok_or_else(nothing)?;
    let first = data.get(place..).and_then(Group::parse).ok_or_else(nothing)?;
    let start = offset + place as u64;
    let end = foreign_tags::trailing_start(&mut input)?.max(start);
    let format = (ContainerFormat::TrueHd, Walker::new(TrueHdSyntax, first, end));
    FramedDemuxer::new(input, format, (start, first), Extent::default(), Problems::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_wrong_major_sync_is_worth_all_attempts() {
        let mut file = include_bytes!("../../tests/corpus/truehd/surround.thd").to_vec();
        let group = Group::parse(&file).unwrap();
        // The length of the second unit, for which the next major sync is looked for.
        let second = usize::from(u16::from_be_bytes([file[0], file[1]]) & 0xfff) * 2;
        file[second + 1] ^= 0xff;
        assert_eq!(Group::parse(&file).map(|found| found.bytes), Some(group.bytes));
        assert!(!TrueHdSyntax.may_have_wrong_byte(&file));
        file[UNIT_HEADER_BYTES] ^= 1;
        assert!(Group::parse(&file).is_none());
        assert!(TrueHdSyntax.may_have_wrong_byte(&file));
    }
}
