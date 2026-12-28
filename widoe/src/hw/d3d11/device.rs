//! A graphics card and what it decodes.

use std::ptr;

use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::{
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0,
                D3D11_DECODER_PROFILE_H264_VLD_NOFGT, D3D11_DECODER_PROFILE_HEVC_VLD_MAIN,
                D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10, D3D11_DECODER_PROFILE_VP9_VLD_10BIT_PROFILE2,
                D3D11_DECODER_PROFILE_VP9_VLD_PROFILE0, D3D11_SDK_VERSION, ID3D11Device, ID3D11DeviceContext,
                ID3D11VideoContext, ID3D11VideoDevice,
            },
            Dxgi::{
                Common::{DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_FORMAT_P010},
                DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND, IDXGIAdapter1, IDXGIFactory1,
            },
        },
    },
    core::{GUID, Interface},
};

use self::library::functions;
use crate::{
    decoders::common::error::Result,
    hw::{
        com::{created, failed, made},
        dxva::Profile,
        frames::Format,
    },
};

mod library {
    use std::ffi::c_void;

    use windows::{
        Win32::{
            Foundation::HMODULE,
            Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_FEATURE_LEVEL},
        },
        core::{GUID, HRESULT},
    };

    crate::hw::loading::functions! {
        graphics = "dxgi.dll";
        direct = "d3d11.dll";
        {
            graphics create_factory = "CreateDXGIFactory1" (*const GUID, *mut *mut c_void) -> HRESULT;
            direct create_device = "D3D11CreateDevice" (*mut c_void, D3D_DRIVER_TYPE, HMODULE, u32, *const D3D_FEATURE_LEVEL, u32, u32, *mut *mut c_void, *mut D3D_FEATURE_LEVEL, *mut *mut c_void) -> HRESULT;
        }
    }
}

pub(super) const fn guid_of(profile: Profile) -> GUID {
    match profile {
        Profile::H264 => D3D11_DECODER_PROFILE_H264_VLD_NOFGT,
        Profile::HevcMain => D3D11_DECODER_PROFILE_HEVC_VLD_MAIN,
        Profile::HevcMain10 => D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10,
        Profile::Vp9Profile0 => D3D11_DECODER_PROFILE_VP9_VLD_PROFILE0,
        Profile::Vp9Profile2 => D3D11_DECODER_PROFILE_VP9_VLD_10BIT_PROFILE2,
        Profile::Av1Profile0 => D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0,
    }
}

pub(super) const fn samples_of(format: Format) -> DXGI_FORMAT {
    match format {
        Format::Nv12 => DXGI_FORMAT_NV12,
        Format::P010 => DXGI_FORMAT_P010,
    }
}

pub(super) struct Adapter {
    /// With its number, for example `dxgi:0`.
    pub(super) name: String,
    description: String,
    adapter: IDXGIAdapter1,
}

/// All but those that are software.
pub(super) fn adapters() -> Result<Vec<Adapter>> {
    let functions = functions()?;
    let wanted = IDXGIFactory1::IID;
    // SAFETY: the function makes an object with the interface that it is asked for.
    let factory: IDXGIFactory1 = unsafe {
        created("CreateDXGIFactory1", |place| {
            (functions.create_factory)(&raw const wanted, place)
        })
    }?;
    let mut adapters = Vec::new();
    for number in 0.. {
        // SAFETY: the object is valid, and any number may be asked for.
        let adapter = match unsafe { factory.EnumAdapters1(number) } {
            Ok(adapter) => adapter,
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(error) => return Err(failed("EnumAdapters1")(error)),
        };
        // SAFETY: the object is valid.
        let facts = unsafe { adapter.GetDesc1() }.map_err(failed("GetDesc1"))?;
        if facts.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0.cast_unsigned() != 0 {
            continue;
        }
        let description = facts.Description.split(|&unit| unit == 0).next().unwrap_or_default();
        adapters.push(Adapter {
            name: format!("dxgi:{number}"),
            description: String::from_utf16_lossy(description),
            adapter,
        });
    }
    Ok(adapters)
}

pub(super) struct Device {
    name: String,
    driver: String,
    pub(super) device: ID3D11Device,
    pub(super) context: ID3D11DeviceContext,
    pub(super) video: ID3D11VideoDevice,
    pub(super) video_context: ID3D11VideoContext,
}

// SAFETY: objects of Direct3D belong to no thread. Those that make things may be used by several at a time, the contexts by
// one: a device is made for one decoder, which gets one call at a time.
unsafe impl Send for Device {}
// SAFETY: as above.
unsafe impl Sync for Device {}

impl Device {
    pub(super) fn open(adapter: Adapter) -> Result<Self> {
        let functions = functions()?;
        let (mut device, mut context) = (ptr::null_mut(), ptr::null_mut());
        // SAFETY: the adapter lives until the call is over, no levels means the usual ones, and there are places for the
        // results, one of which is not asked for.
        let status = unsafe {
            (functions.create_device)(
                adapter.adapter.as_raw(),
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT.0,
                ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &raw mut device,
                ptr::null_mut(),
                &raw mut context,
            )
        };
        // SAFETY: a place is empty or holds an object of that interface with a reference that is ours.
        let (device, context) = unsafe {
            (
                (!device.is_null()).then(|| ID3D11Device::from_raw(device)),
                (!context.is_null()).then(|| ID3D11DeviceContext::from_raw(context)),
            )
        };
        status.ok().map_err(failed("D3D11CreateDevice"))?;
        let device = made("D3D11CreateDevice", device)?;
        let context = made("D3D11CreateDevice", context)?;
        let video = device.cast().map_err(failed("a device without video"))?;
        let video_context = context.cast().map_err(failed("a device without video"))?;
        Ok(Self {
            name: adapter.name,
            driver: adapter.description,
            device,
            context,
            video,
            video_context,
        })
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }

    /// The name that the driver gives to the card.
    pub(super) fn driver(&self) -> &str {
        &self.driver
    }

    pub(super) fn profiles(&self) -> Vec<GUID> {
        // SAFETY: the object is valid, and only numbers below the count are asked for.
        unsafe {
            let count = self.video.GetVideoDecoderProfileCount();
            (0..count)
                .filter_map(|index| self.video.GetVideoDecoderProfile(index).ok())
                .collect()
        }
    }

    pub(super) fn takes(&self, profile: Profile, format: Format) -> bool {
        let guid = guid_of(profile);
        // SAFETY: the object and the profile are valid.
        let result = unsafe { self.video.CheckVideoDecoderFormat(&raw const guid, samples_of(format)) };
        result.is_ok_and(windows::core::BOOL::as_bool)
    }
}
