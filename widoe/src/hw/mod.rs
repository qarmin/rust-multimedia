//! Video decoding and encoding by the graphics card for widoe, through drivers whose libraries are opened at run time,
//! or that are parts of macOS: a missing library, device or profile is a reason that [`probe`] tells, not a failure.
//!
//! The parsers of `decoders` read the stream and say what every picture depends on
//! ([`PicturePlanner`](crate::decoders::common::accelerated::PicturePlanner)); a backend only hands that to its driver and reads
//! the samples back. Drivers hide damage and may crash on it, so nothing that judges a file may use this module, and
//! [`guard`] keeps a driver that took the process down from doing it again.

#![cfg_attr(
    not(all(feature = "encode-hardware", target_os = "linux", target_pointer_width = "64")),
    allow(
        dead_code,
        reason = "the backends share helpers, and this build lacks some of them or the encoders"
    )
)]

#[cfg(windows)]
mod com;
#[cfg(windows)]
mod d3d11;
mod decoder;
#[cfg(any(test, windows))]
#[cfg_attr(not(windows), expect(dead_code, reason = "only its tests run on this system"))]
mod dxva;
mod encoder;
#[cfg(any(test, target_os = "linux", windows, target_os = "macos"))]
mod first_picture;
mod frames;
pub mod guard;
#[cfg(test)]
mod jobs;
#[cfg(any(
    target_os = "linux",
    all(any(target_os = "linux", windows), target_pointer_width = "64"),
    windows
))]
mod loading;
#[cfg(windows)]
mod mediafoundation;
mod missing;
#[cfg(all(any(target_os = "linux", windows), target_pointer_width = "64"))]
mod nvidia;
mod packets;
mod plain;
#[cfg(any(test, all(any(target_os = "linux", windows), target_pointer_width = "64"), windows))]
mod scans;
#[cfg(any(test, target_os = "macos"))]
mod sets;
mod streams;
#[cfg(test)]
mod threads_tests;
mod units;
mod upload;
#[cfg(target_os = "linux")]
mod vaapi;
#[cfg(target_os = "macos")]
mod videotoolbox;
#[cfg(any(test, windows, target_os = "macos"))]
mod written;

use std::fmt;

#[cfg(not(windows))]
use missing as d3d11;
#[cfg(not(windows))]
use missing as mediafoundation;
#[cfg(not(all(any(target_os = "linux", windows), target_pointer_width = "64")))]
use missing as nvidia;
#[cfg(not(target_os = "linux"))]
use missing as vaapi;
#[cfg(not(target_os = "macos"))]
use missing as videotoolbox;

use crate::{
    decoders::common::{
        VideoDecoder,
        error::{Error, Result},
        limits::Limits,
        media::VideoCodec,
    },
    encoders::common::{Codec, EncoderConfig, VideoEncoder},
};

/// An interface of drivers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Backend {
    /// Linux with graphics of Intel and AMD.
    VaApi,
    /// Linux and Windows with graphics of NVIDIA: NVDEC and NVENC.
    Nvidia,
    /// Windows with graphics of any vendor, for decoding only: Direct3D 11 with DirectX Video Acceleration.
    D3d11,
    /// macOS.
    VideoToolbox,
    /// Windows with graphics of any vendor, for encoding only.
    MediaFoundation,
}

impl Backend {
    /// The one with this [`name`](Self::name).
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|known| known.name() == name)
    }

    /// The one that can do more comes first where a system has two.
    pub const ALL: [Self; 5] = [
        Self::VaApi,
        Self::Nvidia,
        Self::D3d11,
        Self::VideoToolbox,
        Self::MediaFoundation,
    ];

    /// Short and without spaces, for options and names of files.
    pub const fn name(self) -> &'static str {
        match self {
            Self::VaApi => "vaapi",
            Self::Nvidia => "nvidia",
            Self::D3d11 => "d3d11",
            Self::VideoToolbox => "videotoolbox",
            Self::MediaFoundation => "mediafoundation",
        }
    }
}

impl fmt::Display for Backend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::VaApi => "VA-API",
            Self::Nvidia => "NVIDIA",
            Self::D3d11 => "Direct3D 11",
            Self::VideoToolbox => "VideoToolbox",
            Self::MediaFoundation => "Media Foundation",
        })
    }
}

/// Which hardware to use; by default the first that takes the codec.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    pub backend: Option<Backend>,
    /// Name as in [`Device::name`], for example `/dev/dri/renderD128`, `cuda:0` or `dxgi:0`.
    pub device: Option<String>,
    /// Makes it an error when the hardware refuses, where those who use this module would otherwise go on with software.
    pub without_software: bool,
}

impl Choice {
    /// A backend by its [`name`](Backend::name), or else a device.
    pub fn of_name(name: &str) -> Self {
        let backend = Backend::from_name(name);
        Self {
            backend,
            device: backend.is_none().then(|| name.to_owned()),
            without_software: false,
        }
    }
}

/// A codec that a device takes, with pictures up to a size when the driver tells one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ability {
    pub codec: VideoCodec,
    pub bit_depth: u8,
    pub largest: Option<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub driver: String,
    pub decodes: Vec<Ability>,
    pub encodes: Vec<Ability>,
}

/// What a backend found, or why it cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub backend: Backend,
    pub devices: Result<Vec<Device>, String>,
}

/// Looks at every backend. This loads drivers, which takes some milliseconds each.
pub fn probe() -> Vec<Probe> {
    let of_backend = |backend| Probe {
        backend,
        devices: devices(backend).map_err(|error| error.to_string()),
    };
    Backend::ALL.into_iter().map(of_backend).collect()
}

fn devices(backend: Backend) -> Result<Vec<Device>> {
    if let Some(reason) = guard::blocked(backend) {
        return Err(Error::Unsupported(reason));
    }
    let _guard = guard::enter(backend, "probe");
    match backend {
        Backend::VaApi => vaapi::devices(),
        Backend::Nvidia => nvidia::devices(),
        Backend::D3d11 => d3d11::devices(),
        Backend::VideoToolbox => videotoolbox::devices(),
        Backend::MediaFoundation => mediafoundation::devices(),
    }
}

/// A decoder or an encoder and where it comes from.
pub struct Opened<T> {
    pub backend: Backend,
    pub coder: T,
    /// Why the backends before this one were not taken.
    pub passed_over: Vec<String>,
}

/// The first backend that does not refuse, or the reasons of all.
fn open_first<T>(
    choice: &Choice,
    work: &str,
    what: &dyn fmt::Display,
    open: impl Fn(Backend, guard::Guard) -> Result<T>,
) -> Result<Opened<T>> {
    let mut reasons = Vec::new();
    for backend in Backend::ALL {
        if choice.backend.is_some_and(|wanted| wanted != backend) {
            continue;
        }
        if let Some(reason) = guard::blocked(backend) {
            reasons.push(reason);
            continue;
        }
        match open(backend, guard::enter(backend, work)) {
            Err(Error::Unsupported(reason)) => reasons.push(format!("{backend}: {reason}")),
            opened => {
                return opened.map(|coder| Opened {
                    backend,
                    coder,
                    passed_over: reasons,
                });
            }
        }
    }
    let reasons = reasons.join("; ");
    Err(Error::Unsupported(format!("{work} {what} in hardware: {reasons}")))
}

/// Opens a decoder of the first device that takes the codec. Whether it takes the stream turns out with the first packet:
/// [`Error::Unsupported`] from this or any later call means that software should decode instead, also what was sent before.
///
/// `config` is the same as for the decoders of the library.
pub fn open_decoder(
    codec: VideoCodec,
    config: &[u8],
    limits: Limits,
    choice: &Choice,
) -> Result<Opened<Box<dyn VideoDecoder + Send>>> {
    let device = choice.device.as_deref();
    open_first(choice, "decoding", &codec, |backend, guard| match backend {
        Backend::VaApi => vaapi::open_decoder(codec, config, limits, device, guard),
        Backend::Nvidia => nvidia::open_decoder(codec, config, limits, device, guard),
        Backend::D3d11 => d3d11::open_decoder(codec, config, limits, device, guard),
        Backend::VideoToolbox => videotoolbox::open_decoder(codec, config, limits, device, guard),
        Backend::MediaFoundation => mediafoundation::open_decoder(codec, config, limits, device, guard),
    })
}

/// Opens an encoder of the first device that takes the codec and the size of the pictures. Pictures are never reordered, and
/// [`EncoderConfig::speed`] counts as far as the driver has levels for it.
///
/// The first picture is encoded before its call returns, so a driver that cannot do it says so while another encoder can still
/// take over. A failure after that is final.
pub fn open_encoder(
    codec: Codec,
    config: EncoderConfig,
    choice: &Choice,
) -> Result<Opened<Box<dyn VideoEncoder + Send>>> {
    config
        .validate(codec)
        .map_err(|crate::encoders::common::Error::Unsupported(reason)| Error::Unsupported(reason))?;
    if config.decoder_buffer.is_some() {
        // a picture that is too large would have to be coded again
        return Err(decoder::refused("the buffer of a decoder is not observed"));
    }
    let device = choice.device.as_deref();
    open_first(choice, "encoding", &codec, |backend, guard| match backend {
        Backend::VaApi => vaapi::open_encoder(codec, config, device, guard),
        Backend::Nvidia => nvidia::open_encoder(codec, config, device, guard),
        Backend::D3d11 => d3d11::open_encoder(codec, config, device, guard),
        Backend::VideoToolbox => videotoolbox::open_encoder(codec, config, device, guard),
        Backend::MediaFoundation => mediafoundation::open_encoder(codec, config, device, guard),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_means_a_backend_or_a_device() {
        for backend in Backend::ALL {
            let choice = Choice::of_name(backend.name());
            assert_eq!((choice.backend, choice.device), (Some(backend), None));
        }
        let choice = Choice::of_name("cuda:0");
        assert_eq!((choice.backend, choice.device.as_deref()), (None, Some("cuda:0")));
    }
}
