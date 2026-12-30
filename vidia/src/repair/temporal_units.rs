//! MP4 files that lost their movie box and hold AV1, whose units tell their sizes and whose pictures are numbered.

use super::RepairOptions;
use crate::{
    codecs::{av1, av1_sequence, av1_sequence::Av1Sequence},
    containers::mp4::bare::{BareDemuxer, BareSample, SampleEntry},
    error::Result,
    media::{Orientation, TimeBase, VideoCodec, VideoTrack},
};

const DEFAULT_FRAME_TIME: TimeBase = TimeBase::new(1, 25);
const LEAST_PICTURES: usize = 2;
/// Of the file. Fewer pictures are found by chance in other data.
const LEAST_PART: usize = 8;

/// Finds the pictures, and whether their rate is known.
pub(super) fn open<'a>(data: &'a [u8], options: &RepairOptions) -> Result<Option<(BareDemuxer<'a>, bool)>> {
    let units = av1::find_temporal_units(data, &|| options.control.flag().is_cancelled());
    options.control.check()?;
    let bytes: usize = units.iter().map(|unit| unit.range.len()).sum();
    if bytes < data.len() / LEAST_PART {
        return Ok(None);
    }
    let first = units.first().and_then(|first| data.get(first.range.clone()));
    let Some(first) = first.filter(|_| units.len() >= LEAST_PICTURES) else {
        return Ok(None);
    };
    let (Some(config), Some((width, height))) = (av1_sequence::record(first), av1::picture_size(first)) else {
        return Ok(None);
    };
    let own = Av1Sequence::of_packet(first).and_then(|sequence| sequence.rate);
    let own = own.map(|(pictures, seconds)| TimeBase::new(seconds, pictures));
    let given = options.reference.as_ref();
    let given = given.filter(|reference| reference.codec == VideoCodec::Av1);
    let known = own.or_else(|| given.map(|reference| reference.frame_time));
    let video = VideoTrack {
        codec: VideoCodec::Av1,
        width,
        height,
        orientation: Orientation::UPRIGHT,
        pixel_aspect: None,
        color: Default::default(),
        hdr: Default::default(),
        scanning: None,
    };
    let samples = (0..).zip(units).map(|(rank, unit)| BareSample {
        range: unit.range,
        key: unit.key,
        rank: Some(rank),
    });
    let frame_time = known.unwrap_or(DEFAULT_FRAME_TIME);
    let demuxer = BareDemuxer::new(data, video, SampleEntry::Av1, config, frame_time, samples.collect());
    Ok(Some((demuxer, known.is_some())))
}
