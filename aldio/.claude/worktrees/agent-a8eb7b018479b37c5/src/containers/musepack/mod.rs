//! Musepack, versions 7 and 8 of its stream. The sound is not decoded.

mod sv7;
mod sv8;

use super::{Demuxer, foreign_tags};
use crate::{
    error::Result,
    input::Input,
    media::{Codec, CodecId, TimeBase, Track},
    samples::{Channels, SampleFormat},
};

/// Samples of one channel in a frame.
const FRAME_SAMPLES: u64 = 1152;
const SAMPLE_RATES: [u32; 4] = [44_100, 48_000, 37_800, 32_000];

pub(super) fn open(mut input: Input<'_>, start: u64) -> Result<Box<dyn Demuxer + '_>> {
    let end = foreign_tags::trailing_start(&mut input)?.max(start);
    let is_new = input.up_to(start, sv8::MAGIC.len())? == sv8::MAGIC;
    Ok(if is_new {
        Box::new(sv8::Sv8Demuxer::open(input, start, end)?)
    } else {
        Box::new(sv7::Sv7Demuxer::open(input, start, end)?)
    })
}

fn track(name: &'static str, sample_rate: u32, channels: u16, samples: Option<u64>, coded_bytes: u64) -> Track {
    Track {
        id: 0,
        codec: Codec::Other(CodecId::Named(name)),
        sample_rate,
        channels: Channels::new(channels),
        sample_format: SampleFormat::F32,
        time_base: TimeBase::of_samples(sample_rate),
        samples,
        coded_bytes: Some(coded_bytes),
        codec_config: Vec::new(),
    }
}
