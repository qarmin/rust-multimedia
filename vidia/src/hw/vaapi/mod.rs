//! VA-API, the interface of the drivers of Intel and AMD on Linux.

mod av1;
mod display;
mod encode;
mod engine;
#[expect(
    non_upper_case_globals,
    non_snake_case,
    dead_code,
    reason = "generated with the names of the headers, and with whole structures"
)]
mod ffi;
mod h264;
mod hevc;
mod library;
mod vp9;

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError, Weak},
};

pub(crate) use self::encode::open as open_encoder;
use self::{
    display::Display,
    engine::{PictureCodec, VaEngine, surface_format},
    ffi::{VAEntrypointVLD, VAProfile},
};
use crate::{
    decoders::{
        av1::Av1Planner,
        common::{
            VideoDecoder,
            accelerated::PicturePlanner,
            error::{Error, Result},
            limits::Limits,
            media::VideoCodec,
        },
        h264::H264Planner,
        hevc::HevcPlanner,
        vp9::Vp9Planner,
    },
    hw::{
        Ability, Device,
        decoder::{HardwareDecoder, refused},
        frames::Format,
        guard::Guard,
        plain::{Bits, Plain},
    },
};

/// Vendors as the PCI bus numbers them. NVIDIA has an interface of its own.
const VENDORS: [&str; 2] = ["0x8086", "0x1002"];

/// What this module can decode, with the profiles that cover it, the narrowest one first.
const CODECS: [(VideoCodec, u8, &[VAProfile]); 8] = [
    (VideoCodec::H264, 8, h264::PROFILES),
    (VideoCodec::H264, 10, h264::DEEP_PROFILES),
    (VideoCodec::Hevc, 8, hevc::PROFILES),
    (VideoCodec::Hevc, 10, hevc::DEEP_PROFILES),
    (VideoCodec::Vp9, 8, vp9::PROFILES),
    (VideoCodec::Vp9, 10, vp9::DEEP_PROFILES),
    (VideoCodec::Av1, 8, av1::PROFILES),
    (VideoCodec::Av1, 10, av1::PROFILES),
];

fn render_nodes() -> Vec<String> {
    const DIRECTORY: &str = "/sys/class/drm";
    let Ok(entries) = std::fs::read_dir(DIRECTORY) else {
        return Vec::new();
    };
    let mut nodes: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let vendor = std::fs::read_to_string(entry.path().join("device/vendor")).ok()?;
            (name.starts_with("renderD") && VENDORS.contains(&vendor.trim())).then(|| format!("/dev/dri/{name}"))
        })
        .collect();
    nodes.sort();
    nodes
}

fn no_device() -> Error {
    refused("no graphics card of Intel or AMD")
}

fn abilities(display: &Display) -> Vec<Ability> {
    let ability = |(codec, bit_depth, profiles): (VideoCodec, u8, &[VAProfile])| {
        let wanted = surface_format(Format::of_depth(bit_depth).ok()?);
        profiles.iter().find_map(|&profile| {
            if !display.has(profile, VAEntrypointVLD) {
                return None;
            }
            let limits = display.limits(profile, VAEntrypointVLD);
            (limits.surface_formats & wanted != 0).then_some(Ability {
                codec,
                bit_depth,
                largest: limits.largest,
            })
        })
    };
    CODECS.into_iter().filter_map(ability).collect()
}

pub(crate) fn devices() -> Result<Vec<Device>> {
    let mut devices = Vec::new();
    let mut failure = no_device();
    for name in render_nodes() {
        match Display::open(&name) {
            Ok(display) => devices.push(Device {
                name,
                driver: display.driver(),
                decodes: abilities(&display),
                encodes: encode::abilities(&display),
            }),
            Err(error) => failure = error,
        }
    }
    if devices.is_empty() { Err(failure) } else { Ok(devices) }
}

pub(crate) fn open_decoder(
    codec: VideoCodec,
    config: &[u8],
    limits: Limits,
    device: Option<&str>,
    guard: Guard,
) -> Result<Box<dyn VideoDecoder + Send>> {
    let display = find_display(device, &codec.to_string(), |display| {
        abilities(display).iter().any(|ability| ability.codec == codec)
    })?;
    match codec {
        VideoCodec::H264 => {
            let planner = H264Planner::new(config, limits)?;
            Ok(decoder::<h264::H264, _>(planner, display, guard))
        }
        VideoCodec::Hevc => {
            let planner = HevcPlanner::new(config, limits)?;
            Ok(decoder::<hevc::Hevc, _>(planner, display, guard))
        }
        VideoCodec::Vp9 => Ok(decoder::<vp9::Vp9, _>(Vp9Planner::new(limits), display, guard)),
        VideoCodec::Av1 => Ok(decoder::<av1::Av1, _>(Av1Planner::new(config, limits), display, guard)),
        _ => Err(refused(format_args!("{codec} is not supported by VA-API here"))),
    }
}

fn decoder<C: PictureCodec + 'static, P: PicturePlanner<Job = C::Job> + Send + 'static>(
    planner: P,
    display: Arc<Display>,
    guard: Guard,
) -> Box<dyn VideoDecoder + Send> {
    Box::new(HardwareDecoder::new(planner, VaEngine::<C>::new(display), guard))
}

/// The display of a node that something still uses, or a new one: after every seek a new decoder is opened while the old
/// one still lives, and starting the driver again would only cost time.
fn shared_display(node: &str) -> Result<Arc<Display>> {
    static IN_USE: Mutex<BTreeMap<String, Weak<Display>>> = Mutex::new(BTreeMap::new());
    let mut in_use = IN_USE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(display) = in_use.get(node).and_then(Weak::upgrade) {
        return Ok(display);
    }
    let display = Arc::new(Display::open(node)?);
    in_use.insert(node.to_owned(), Arc::downgrade(&display));
    Ok(display)
}

/// The device asked for, or the first one that `takes` what is wanted of it.
fn find_display(device: Option<&str>, wanted: &str, takes: impl Fn(&Display) -> bool) -> Result<Arc<Display>> {
    let nodes = device.map_or_else(render_nodes, |device| vec![device.to_owned()]);
    let mut failure = no_device();
    for node in nodes {
        match shared_display(&node) {
            Ok(display) if takes(&display) => return Ok(display),
            Ok(display) => failure = refused(format_args!("{} on {node} lacks {wanted}", display.driver())),
            Err(error) => failure = error,
        }
    }
    Err(failure)
}
