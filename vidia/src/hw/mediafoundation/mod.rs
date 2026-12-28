//! Media Foundation of Windows: the encoders that drivers of Intel, AMD and NVIDIA install there as "hardware MFT". Its
//! library is opened at run time, as some editions of Windows lack it; the COM interfaces come from the crate `windows`.

mod settings;
mod stream;

use std::{ffi::c_void, slice, sync::OnceLock};

use windows::{
    Win32::{
        Media::MediaFoundation::{
            IMFActivate, MF_VERSION, MFMediaType_Video, MFSTARTUP_LITE, MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_HARDWARE_VENDOR_ID_Attribute,
            MFT_FRIENDLY_NAME_Attribute, MFT_REGISTER_TYPE_INFO,
        },
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
    },
    core::{GUID, Interface},
};

use self::{
    library::functions,
    settings::{pixels_of, subtype_of},
    stream::Stream,
};
use crate::{
    decoders::common::{VideoDecoder, error::Result, limits::Limits, media::VideoCodec},
    encoders::common::{Codec, EncoderConfig, Look, VideoEncoder},
    hw::{
        Ability, Device,
        com::failed,
        decoder::refused,
        encoder::{Engine, HardwareEncoder, Planned},
        frames::Format,
        guard::Guard,
        upload::Samples,
        written::{Headers, Kind, SMALLEST_SIDE},
    },
};

mod library {
    use std::ffi::c_void;

    use windows::{
        Win32::Media::MediaFoundation::MFT_REGISTER_TYPE_INFO,
        core::{GUID, HRESULT},
    };

    crate::hw::loading::functions! {
        platform = "mfplat.dll";
        {
            platform startup = "MFStartup" (u32, u32) -> HRESULT;
            platform enumerate = "MFTEnumEx" (GUID, u32, *const MFT_REGISTER_TYPE_INFO, *const MFT_REGISTER_TYPE_INFO, *mut *mut *mut c_void, *mut u32) -> HRESULT;
            platform create_media_type = "MFCreateMediaType" (*mut *mut c_void) -> HRESULT;
            platform create_sample = "MFCreateSample" (*mut *mut c_void) -> HRESULT;
            platform create_memory_buffer = "MFCreateMemoryBuffer" (u32, *mut *mut c_void) -> HRESULT;
        }
    }
}

/// COM on a thread until the thread ends.
struct Apartment {
    is_ours: bool,
}

impl Apartment {
    fn join() -> Self {
        // SAFETY: there is no pointer. A thread in another kind of apartment stays there, which the objects of Media
        // Foundation do not mind.
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self {
            is_ours: result.is_ok(),
        }
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.is_ours {
            // SAFETY: it stands against the call in `join`, which worked on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// Every thread has to call it before it touches an object of Media Foundation.
fn join_com() {
    thread_local! {
        static APARTMENT: Apartment = Apartment::join();
    }
    // a thread that ends has no use for it any more
    let _ = APARTMENT.try_with(|_| {});
}

/// Media Foundation runs from the first call on as long as the process does.
fn start() -> Result<()> {
    static STARTED: OnceLock<Result<(), String>> = OnceLock::new();
    join_com();
    let startup = functions()?.startup;
    let begin = || {
        // SAFETY: COM runs on this thread, and there are no pointers.
        let status = unsafe { startup(MF_VERSION, MFSTARTUP_LITE) };
        status.ok().map_err(|error| format!("MFStartup: {error}"))
    };
    STARTED.get_or_init(begin).clone().map_err(refused)
}

/// The encoders of drivers for such pictures, in the order of Media Foundation, which puts the best one first.
fn encoders(kind: Kind, format: Format) -> Result<Vec<IMFActivate>> {
    start()?;
    let of_type = |subtype| MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };
    let (input, output) = (of_type(pixels_of(format)), of_type(subtype_of(kind)));
    let flags = (MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0).cast_unsigned();
    let mut list: *mut *mut c_void = std::ptr::null_mut();
    let mut count = 0;
    // SAFETY: the types live until the call is over, and there are places for the list and its length.
    let status = unsafe {
        (functions()?.enumerate)(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags,
            &raw const input,
            &raw const output,
            &raw mut list,
            &raw mut count,
        )
    };
    status.ok().map_err(failed("MFTEnumEx"))?;
    if list.is_null() {
        return Ok(Vec::new());
    }
    // SAFETY: the list has so many entries, and with it the references to all objects became ours.
    let encoders = unsafe { slice::from_raw_parts(list, count as usize) }
        .iter()
        .filter(|raw| !raw.is_null())
        // SAFETY: as above, each is taken once.
        .map(|&raw| unsafe { IMFActivate::from_raw(raw) })
        .collect();
    // SAFETY: the list was allocated for us and is not used any more.
    unsafe { CoTaskMemFree(Some(list.cast_const().cast())) };
    Ok(encoders)
}

fn text_of(encoder: &IMFActivate, key: &GUID) -> Option<String> {
    // SAFETY: the object and the key are valid, and the text has room for its end.
    let text = unsafe {
        let mut text = vec![0_u16; encoder.GetStringLength(key).ok()? as usize + 1];
        encoder.GetString(key, &mut text, None).ok()?;
        text
    };
    let text = text.split(|&unit| unit == 0).next()?;
    Some(String::from_utf16_lossy(text))
}

/// The vendor as the PCI bus numbers it, for example `VEN_8086`. Media Foundation tells nothing about the card that is the
/// same for all of its encoders.
fn device_of(encoder: &IMFActivate) -> String {
    text_of(encoder, &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute).unwrap_or_else(|| "unknown".to_owned())
}

fn name_of(encoder: &IMFActivate) -> String {
    text_of(encoder, &MFT_FRIENDLY_NAME_Attribute).unwrap_or_else(|| "an encoder without a name".to_owned())
}

pub(crate) fn devices() -> Result<Vec<Device>> {
    let mut devices: Vec<Device> = Vec::new();
    for (kind, bit_depth) in Kind::STREAMS {
        for encoder in encoders(kind, Format::of_depth(bit_depth)?)? {
            let name = device_of(&encoder);
            let ability = Ability {
                codec: kind.video_codec(),
                bit_depth,
                largest: None,
            };
            if let Some(known) = devices.iter_mut().find(|device| device.name == name) {
                if !known.encodes.contains(&ability) {
                    known.encodes.push(ability);
                }
            } else {
                devices.push(Device {
                    name,
                    driver: name_of(&encoder),
                    decodes: Vec::new(),
                    encodes: vec![ability],
                });
            }
        }
    }
    if devices.is_empty() {
        return Err(refused("no driver has an encoder"));
    }
    Ok(devices)
}

pub(crate) fn open_decoder(
    codec: VideoCodec,
    _config: &[u8],
    _limits: Limits,
    _device: Option<&str>,
    _guard: Guard,
) -> Result<Box<dyn VideoDecoder + Send>> {
    Err(refused(format_args!("{codec} is not decoded with Media Foundation")))
}

pub(crate) fn open_encoder(
    codec: Codec,
    config: EncoderConfig,
    device: Option<&str>,
    guard: Guard,
) -> Result<Box<dyn VideoEncoder + Send>> {
    let (width, height, bit_depth) = (config.width, config.height, config.bit_depth);
    let kind = Kind::of(codec).filter(|&kind| Kind::STREAMS.contains(&(kind, bit_depth)));
    let kind = kind.ok_or_else(|| refused(format_args!("no encoder for {codec} of {bit_depth} bits here")))?;
    if width % 2 != 0 || height % 2 != 0 || width.min(height) < SMALLEST_SIDE {
        return Err(refused(format_args!(
            "pictures of {width}x{height} are left to software"
        )));
    }
    let format = Format::of_depth(bit_depth)?;
    let found = encoders(kind, format)?
        .into_iter()
        .find(|encoder| device.is_none_or(|device| device_of(encoder) == device));
    let encoder = found.ok_or_else(|| {
        let device = device.unwrap_or("any device");
        refused(format_args!(
            "no driver encodes {codec} of {bit_depth} bits on {device}"
        ))
    })?;
    let engine = MfEncoder {
        kind,
        format,
        config,
        encoder: Shared(encoder),
        stream: None,
        headers: Headers::new(kind, config),
    };
    Ok(Box::new(HardwareEncoder::new(engine, config, guard)))
}

/// An object that may be used by one thread after another.
struct Shared<T>(T);

// SAFETY: the encoders of drivers are free-threaded, and each thread joins COM before it uses one.
#[expect(clippy::non_send_fields_in_send_ty, reason = "that is what the type is for")]
unsafe impl Send for Shared<IMFActivate> {}
// SAFETY: as above, and so is what Media Foundation makes itself.
#[expect(clippy::non_send_fields_in_send_ty, reason = "that is what the type is for")]
unsafe impl Send for Shared<Stream> {}

struct MfEncoder {
    kind: Kind,
    format: Format,
    config: EncoderConfig,
    encoder: Shared<IMFActivate>,
    /// `None` until the first picture tells the colours, which belong to the headers of the stream.
    stream: Option<Shared<Stream>>,
    headers: Headers,
}

impl MfEncoder {
    fn stream(&mut self) -> Result<&mut Stream> {
        let stream = self.stream.as_mut().map(|Shared(stream)| stream);
        stream.ok_or_else(|| refused("no picture is encoded"))
    }
}

impl Engine for MfEncoder {
    fn codec(&self) -> Codec {
        self.kind.codec()
    }

    /// The colours are in it since the first picture.
    fn codec_config(&self, _look: Look) -> Vec<u8> {
        self.headers.record().to_vec()
    }

    fn encode(&mut self, samples: Samples<'_>, picture: &Planned) -> Result<()> {
        join_com();
        if self.stream.is_none() {
            let Shared(encoder) = &self.encoder;
            let stream = Stream::open(encoder, self.kind, self.format, &self.config, picture)?;
            self.stream = Some(Shared(stream));
        }
        self.stream()?.encode(samples, picture)
    }

    fn read(&mut self) -> Result<Vec<u8>> {
        join_com();
        let stream = self.stream()?;
        let picture = stream.read()?;
        let (announced, look) = (stream.announced_headers().to_vec(), stream.look());
        self.headers.packet(&picture, &announced, look)
    }
}

impl Drop for MfEncoder {
    fn drop(&mut self) {
        // the objects are released behind this, maybe on a thread that never used one
        join_com();
    }
}
