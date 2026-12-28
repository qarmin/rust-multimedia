//! Stands in for a backend that is not part of the build.

use crate::{
    decoders::common::{
        VideoDecoder,
        error::{Error, Result},
        limits::Limits,
        media::VideoCodec,
    },
    encoders::common::{Codec, EncoderConfig, VideoEncoder},
    hw::{Device, guard::Guard},
};

fn not_built() -> Error {
    crate::hw::decoder::refused("not part of this build")
}

pub(crate) fn devices() -> Result<Vec<Device>> {
    Err(not_built())
}

pub(crate) fn open_decoder(
    _codec: VideoCodec,
    _config: &[u8],
    _limits: Limits,
    _device: Option<&str>,
    _guard: Guard,
) -> Result<Box<dyn VideoDecoder + Send>> {
    Err(not_built())
}

pub(crate) fn open_encoder(
    _codec: Codec,
    _config: EncoderConfig,
    _device: Option<&str>,
    _guard: Guard,
) -> Result<Box<dyn VideoEncoder + Send>> {
    Err(not_built())
}
