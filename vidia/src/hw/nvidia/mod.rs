//! The interfaces of NVIDIA: NVDEC decodes and NVENC encodes, both on a device of CUDA.

mod cuda;
mod decode;
mod encode;
#[expect(
    non_upper_case_globals,
    non_camel_case_types,
    non_snake_case,
    dead_code,
    clippy::upper_case_acronyms,
    reason = "generated with the names of the headers, and with whole structures"
)]
mod ffi;

use self::cuda::Device;
pub(crate) use self::{decode::open as open_decoder, encode::open as open_encoder};
use crate::{
    decoders::common::error::{Error, Result},
    hw::{
        decoder::refused,
        plain::{Bits, Plain},
    },
};

/// What comes before the number of a device in its name.
const DEVICE_PREFIX: &str = "cuda:";

fn no_device() -> Error {
    refused("no graphics card of NVIDIA")
}

fn names() -> Result<Vec<String>> {
    Ok((0..cuda::count()?)
        .map(|number| format!("{DEVICE_PREFIX}{number}"))
        .collect())
}

fn open(name: &str) -> Result<Device> {
    let unknown = || refused(format_args!("{name} is no device of CUDA"));
    let number = name.strip_prefix(DEVICE_PREFIX).and_then(|number| number.parse().ok());
    let number = number.ok_or_else(unknown)?;
    if !(0..cuda::count()?).contains(&number) {
        return Err(unknown());
    }
    Device::open(number)
}

pub(crate) fn devices() -> Result<Vec<crate::hw::Device>> {
    let mut devices = Vec::new();
    let mut failure = no_device();
    for name in names()? {
        match open(&name) {
            Ok(device) => devices.push(crate::hw::Device {
                name,
                driver: device.name(),
                decodes: decode::abilities(&device).unwrap_or_default(),
                encodes: encode::abilities(&device).unwrap_or_default(),
            }),
            Err(error) => failure = error,
        }
    }
    if devices.is_empty() { Err(failure) } else { Ok(devices) }
}

/// The device asked for, or the first one that `takes` what is wanted of it.
fn find_device(device: Option<&str>, wanted: &str, takes: impl Fn(&Device) -> Result<bool>) -> Result<Device> {
    let names = device.map_or_else(names, |device| Ok(vec![device.to_owned()]))?;
    let mut failure = no_device();
    for name in names {
        let device = open(&name).and_then(|device| Ok((takes(&device)?, device)));
        match device {
            Ok((true, device)) => return Ok(device),
            Ok((false, device)) => failure = refused(format_args!("{} lacks {wanted}", device.name())),
            Err(error) => failure = error,
        }
    }
    Err(failure)
}
