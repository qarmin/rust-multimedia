//! Musepack, versions 7 and 8 of its stream.

mod sv7;
mod sv8;

use super::{Demuxer, foreign_tags};
use crate::{
    codecs::musepack::header::Form,
    error::Result,
    input::Input,
    media::{Codec, TimeBase, Track},
    samples::{Channels, SampleFormat},
};

pub(super) fn open(mut input: Input<'_>, start: u64) -> Result<Box<dyn Demuxer + '_>> {
    let end = foreign_tags::trailing_start(&mut input)?.max(start);
    let is_new = input.up_to(start, sv8::MAGIC.len())? == sv8::MAGIC;
    Ok(if is_new {
        Box::new(sv8::Sv8Demuxer::open(input, start, end)?)
    } else {
        Box::new(sv7::Sv7Demuxer::open(input, start, end)?)
    })
}

fn track(codec: Codec, config: Vec<u8>, form: Form, samples: Option<u64>, coded_bytes: u64) -> Track {
    Track {
        id: 0,
        codec,
        sample_rate: form.sample_rate,
        channels: Channels::new(form.channels),
        sample_format: SampleFormat::F32,
        time_base: TimeBase::of_samples(form.sample_rate),
        samples,
        coded_bytes: Some(coded_bytes),
        codec_config: config,
    }
}
