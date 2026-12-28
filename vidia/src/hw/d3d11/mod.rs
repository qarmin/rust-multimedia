//! Direct3D 11 of Windows with DirectX Video Acceleration, which the drivers of all vendors offer for decoding. Both
//! libraries are parts of Windows, but opened at run time, as some editions lack them.

mod device;
mod engine;
mod session;

use std::sync::Arc;

use self::{device::Device, engine::DxEngine};
use crate::{
    decoders::{
        av1::Av1Planner,
        common::{VideoDecoder, accelerated::PicturePlanner, error::Result, limits::Limits, media::VideoCodec},
        h264::H264Planner,
        hevc::HevcPlanner,
        vp9::Vp9Planner,
    },
    encoders::common::{Codec, EncoderConfig, VideoEncoder},
    hw::{
        Ability,
        decoder::{HardwareDecoder, refused},
        dxva::{PictureCodec, Profile, av1::Av1, h264::H264, hevc::Hevc, vp9::Vp9},
        frames::Format,
        guard::Guard,
    },
};

const CODECS: [(VideoCodec, u8, Profile); 7] = [
    (VideoCodec::H264, 8, Profile::H264),
    (VideoCodec::Hevc, 8, Profile::HevcMain),
    (VideoCodec::Hevc, 10, Profile::HevcMain10),
    (VideoCodec::Vp9, 8, Profile::Vp9Profile0),
    (VideoCodec::Vp9, 10, Profile::Vp9Profile2),
    (VideoCodec::Av1, 8, Profile::Av1Profile0),
    (VideoCodec::Av1, 10, Profile::Av1Profile0),
];

fn abilities(device: &Device) -> Result<Vec<Ability>> {
    let profiles = device.profiles();
    let mut abilities = Vec::new();
    for (codec, bit_depth, profile) in CODECS {
        if profiles.contains(&device::guid_of(profile)) && device.takes(profile, Format::of_depth(bit_depth)?) {
            abilities.push(Ability {
                codec,
                bit_depth,
                largest: None,
            });
        }
    }
    Ok(abilities)
}

pub(crate) fn devices() -> Result<Vec<crate::hw::Device>> {
    let mut devices = Vec::new();
    let mut failure = refused("no graphics card");
    for adapter in device::adapters()? {
        let found = Device::open(adapter).and_then(|device| {
            Ok(crate::hw::Device {
                name: device.name().to_owned(),
                driver: device.driver().to_owned(),
                decodes: abilities(&device)?,
                encodes: Vec::new(),
            })
        });
        match found {
            Ok(device) => devices.push(device),
            Err(error) => failure = error,
        }
    }
    if devices.is_empty() { Err(failure) } else { Ok(devices) }
}

/// The device asked for, or the first one that decodes the codec.
fn find_device(codec: VideoCodec, wanted: Option<&str>) -> Result<Device> {
    let mut failure = refused(wanted.map_or_else(
        || "no graphics card".to_owned(),
        |wanted| format!("no graphics card {wanted}"),
    ));
    for adapter in device::adapters()? {
        if wanted.is_some_and(|wanted| wanted != adapter.name) {
            continue;
        }
        let device = Device::open(adapter).and_then(|device| Ok((abilities(&device)?, device)));
        match device {
            Ok((abilities, device)) if abilities.iter().any(|ability| ability.codec == codec) => return Ok(device),
            Ok((_, device)) => failure = refused(format_args!("{} does not decode {codec}", device.driver())),
            Err(error) => failure = error,
        }
    }
    Err(failure)
}

pub(crate) fn open_decoder(
    codec: VideoCodec,
    config: &[u8],
    limits: Limits,
    device: Option<&str>,
    guard: Guard,
) -> Result<Box<dyn VideoDecoder + Send>> {
    if !CODECS.iter().any(|&(known, ..)| known == codec) {
        return Err(refused(format_args!("{codec} is not decoded with Direct3D here")));
    }
    let device = Arc::new(find_device(codec, device)?);
    match codec {
        VideoCodec::H264 => {
            let planner = H264Planner::new(config, limits)?;
            Ok(decoder::<H264, _>(planner, device, guard))
        }
        VideoCodec::Hevc => {
            let planner = HevcPlanner::new(config, limits)?;
            Ok(decoder::<Hevc, _>(planner, device, guard))
        }
        VideoCodec::Vp9 => Ok(decoder::<Vp9, _>(Vp9Planner::new(limits), device, guard)),
        _ => Ok(decoder::<Av1, _>(Av1Planner::new(config, limits), device, guard)),
    }
}

fn decoder<C: PictureCodec + 'static, P: PicturePlanner<Job = C::Job> + Send + 'static>(
    planner: P,
    device: Arc<Device>,
    guard: Guard,
) -> Box<dyn VideoDecoder + Send> {
    Box::new(HardwareDecoder::new(planner, DxEngine::<C>::new(device), guard))
}

pub(crate) fn open_encoder(
    codec: Codec,
    _config: EncoderConfig,
    _device: Option<&str>,
    _guard: Guard,
) -> Result<Box<dyn VideoEncoder + Send>> {
    Err(refused(format_args!("{codec} is not encoded with Direct3D")))
}
