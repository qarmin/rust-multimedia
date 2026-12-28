//! Decoding with NVDEC.
//!
//! AV1 is left to software: neither the headers nor the guide say how the tiles of a frame are told to the driver.

mod engine;
mod h264;
mod hevc;
mod library;
mod session;
mod vp9;

use std::sync::Arc;

use self::{
    engine::{NvEngine, PictureCodec},
    session::capabilities,
};
use super::{
    cuda::Device,
    ffi::{cudaVideoCodec, cudaVideoCodec_H264, cudaVideoCodec_HEVC, cudaVideoCodec_VP9},
    find_device,
};
use crate::{
    decoders::{
        common::{VideoDecoder, accelerated::PicturePlanner, error::Result, limits::Limits, media::VideoCodec},
        h264::H264Planner,
        hevc::HevcPlanner,
        vp9::Vp9Planner,
    },
    hw::{
        Ability,
        decoder::{HardwareDecoder, refused},
        frames::Format,
        guard::Guard,
    },
};

const CODECS: [(VideoCodec, u8, cudaVideoCodec); 6] = [
    (VideoCodec::H264, 8, cudaVideoCodec_H264),
    (VideoCodec::H264, 10, cudaVideoCodec_H264),
    (VideoCodec::Hevc, 8, cudaVideoCodec_HEVC),
    (VideoCodec::Hevc, 10, cudaVideoCodec_HEVC),
    (VideoCodec::Vp9, 8, cudaVideoCodec_VP9),
    (VideoCodec::Vp9, 10, cudaVideoCodec_VP9),
];

/// More than the driver takes for one decoder makes it refuse.
const MOST_SURFACES: u32 = 32;

pub(super) fn abilities(device: &Device) -> Result<Vec<Ability>> {
    let mut abilities = Vec::new();
    for (codec, bit_depth, number) in CODECS {
        if let Some(most) = capabilities(device, number, Format::of_depth(bit_depth)?)? {
            abilities.push(Ability {
                codec,
                bit_depth,
                largest: Some((most.nMaxWidth, most.nMaxHeight)),
            });
        }
    }
    Ok(abilities)
}

pub(crate) fn open(
    codec: VideoCodec,
    config: &[u8],
    limits: Limits,
    device: Option<&str>,
    guard: Guard,
) -> Result<Box<dyn VideoDecoder + Send>> {
    if !CODECS.iter().any(|&(known, ..)| known == codec) {
        return Err(refused(format_args!("{codec} is not supported through NVDEC here")));
    }
    let device = find_device(device, &codec.to_string(), |device| {
        Ok(abilities(device)?.iter().any(|ability| ability.codec == codec))
    });
    let device = Arc::new(device?);
    match codec {
        VideoCodec::H264 => {
            let planner = H264Planner::new(config, limits)?;
            Ok(decoder::<h264::H264, _>(planner, device, guard))
        }
        VideoCodec::Hevc => {
            let planner = HevcPlanner::new(config, limits)?;
            Ok(decoder::<hevc::Hevc, _>(planner, device, guard))
        }
        _ => Ok(decoder::<vp9::Vp9, _>(Vp9Planner::new(limits), device, guard)),
    }
}

fn decoder<C: PictureCodec + 'static, P: PicturePlanner<Job = C::Job> + Send + 'static>(
    planner: P,
    device: Arc<Device>,
    guard: Guard,
) -> Box<dyn VideoDecoder + Send> {
    Box::new(HardwareDecoder::new(planner, NvEngine::<C>::new(device), guard))
}
