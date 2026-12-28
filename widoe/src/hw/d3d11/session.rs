//! A decoder with its surfaces, which are the layers of one texture.

use std::{ffi::c_void, ptr, slice, sync::Arc, thread, time::Duration};

use windows::{
    Win32::Graphics::{
        Direct3D11::{
            D3D11_BIND_DECODER, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEX2D_VDOV,
            D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11_VDOV_DIMENSION_TEXTURE2D,
            D3D11_VIDEO_DECODER_BUFFER_BITSTREAM, D3D11_VIDEO_DECODER_BUFFER_DESC,
            D3D11_VIDEO_DECODER_BUFFER_INVERSE_QUANTIZATION_MATRIX, D3D11_VIDEO_DECODER_BUFFER_PICTURE_PARAMETERS,
            D3D11_VIDEO_DECODER_BUFFER_SLICE_CONTROL, D3D11_VIDEO_DECODER_BUFFER_TYPE, D3D11_VIDEO_DECODER_CONFIG,
            D3D11_VIDEO_DECODER_DESC, D3D11_VIDEO_DECODER_OUTPUT_VIEW_DESC, D3D11_VIDEO_DECODER_OUTPUT_VIEW_DESC_0,
            ID3D11Texture2D, ID3D11VideoDecoder, ID3D11VideoDecoderOutputView,
        },
        Dxgi::Common::DXGI_SAMPLE_DESC,
    },
    core::{GUID, HRESULT},
};

use super::device::{Device, guid_of, samples_of};
use crate::{
    decoders::common::{accelerated::ShownPicture, error::Result, media::Frame},
    hw::{
        com::{failed, made},
        decoder::refused,
        dxva::{MOST_SURFACES, StreamFormat, Submission},
        frames::{MappedPicture, PlanePlace},
    },
};

/// `DXVA_NoEncrypt`
const NO_ENCRYPTION: GUID = GUID::from_u128(0x1b81bed0_a0c7_11d3_b984_00c04f2e73c5);
/// `E_PENDING` and `D3DERR_WASSTILLDRAWING`, with which a busy decoder asks to try again.
const BUSY: [HRESULT; 2] = [
    HRESULT(0x8000_000A_u32.cast_signed()),
    HRESULT(0x8876_021C_u32.cast_signed()),
];
const MOST_TRIES: usize = 1000;
const PAUSE: Duration = Duration::from_millis(1);

pub(super) struct Session {
    device: Arc<Device>,
    decoder: ID3D11VideoDecoder,
    texture: ID3D11Texture2D,
    /// One for each layer of the texture.
    views: Vec<ID3D11VideoDecoderOutputView>,
    /// The only texture that the processor can read.
    staging: ID3D11Texture2D,
    /// Rows of luma in the textures.
    rows: u32,
    pub(super) format: StreamFormat,
}

// SAFETY: as for `Device`, whose decoder makes one call at a time.
unsafe impl Send for Session {}
// SAFETY: as above.
unsafe impl Sync for Session {}

impl Session {
    pub(super) fn open(device: Arc<Device>, format: StreamFormat) -> Result<Self> {
        let (width, height) = format.size;
        let wanted = D3D11_VIDEO_DECODER_DESC {
            Guid: guid_of(format.profile),
            // the samples of chroma are shared by two rows and columns
            SampleWidth: width.next_multiple_of(2),
            SampleHeight: height.next_multiple_of(2),
            OutputFormat: samples_of(format.format),
        };
        let config = config_for(&device, &wanted, &format)?;
        // SAFETY: both structures live until the call is over.
        let decoder = unsafe { device.video.CreateVideoDecoder(&raw const wanted, &raw const config) }
            .map_err(failed("CreateVideoDecoder"))?;
        let surfaces = format.surfaces.max(config.ConfigMinRenderTargetBuffCount.into());
        let block = format.profile.block();
        let surface = D3D11_TEXTURE2D_DESC {
            Width: width.next_multiple_of(block),
            Height: height.next_multiple_of(block),
            MipLevels: 1,
            ArraySize: surfaces.min(MOST_SURFACES) as u32,
            Format: samples_of(format.format),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_DECODER.0.cast_unsigned(),
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let staging = D3D11_TEXTURE2D_DESC {
            ArraySize: 1,
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0.cast_unsigned(),
            ..surface
        };
        let texture = new_texture(&device, &surface)?;
        let views = (0..surface.ArraySize)
            .map(|layer| new_view(&device, &texture, wanted.Guid, layer))
            .collect::<Result<_>>()?;
        Ok(Self {
            staging: new_texture(&device, &staging)?,
            device,
            decoder,
            texture,
            views,
            rows: surface.Height,
            format,
        })
    }

    pub(super) fn surfaces(&self) -> usize {
        self.views.len()
    }

    pub(super) fn decode(&self, surface: u8, submission: &Submission) -> Result<()> {
        let view = self.views.get(usize::from(surface));
        let view = view.ok_or_else(|| refused("no surface"))?;
        self.begin(view)?;
        let submitted = self.submit(submission);
        // SAFETY: the picture was begun with this decoder.
        let ended = unsafe { self.device.video_context.DecoderEndFrame(&self.decoder) };
        submitted.and(ended.map_err(failed("DecoderEndFrame")))
    }

    fn begin(&self, view: &ID3D11VideoDecoderOutputView) -> Result<()> {
        let context = &self.device.video_context;
        for _ in 0..MOST_TRIES {
            // SAFETY: the decoder and the view belong to the device, and there is no key.
            match unsafe { context.DecoderBeginFrame(&self.decoder, view, 0, None) } {
                Err(error) if BUSY.contains(&error.code()) => thread::sleep(PAUSE),
                result => return result.map_err(failed("DecoderBeginFrame")),
            }
        }
        Err(refused("the decoder stays busy"))
    }

    fn submit(&self, submission: &Submission) -> Result<()> {
        let mut buffers = vec![self.fill(D3D11_VIDEO_DECODER_BUFFER_PICTURE_PARAMETERS, &submission.parameters)?];
        if let Some(matrices) = &submission.matrices {
            buffers.push(self.fill(D3D11_VIDEO_DECODER_BUFFER_INVERSE_QUANTIZATION_MATRIX, matrices)?);
        }
        buffers.push(self.fill(D3D11_VIDEO_DECODER_BUFFER_SLICE_CONTROL, &submission.slices)?);
        buffers.push(self.fill(D3D11_VIDEO_DECODER_BUFFER_BITSTREAM, &submission.data)?);
        // SAFETY: the decoder is valid and the buffers were filled up to the sizes told.
        let submitted = unsafe { self.device.video_context.SubmitDecoderBuffers(&self.decoder, &buffers) };
        submitted.map_err(failed("SubmitDecoderBuffers"))
    }

    /// Copies `bytes` into a buffer of the driver.
    fn fill(&self, kind: D3D11_VIDEO_DECODER_BUFFER_TYPE, bytes: &[u8]) -> Result<D3D11_VIDEO_DECODER_BUFFER_DESC> {
        let context = &self.device.video_context;
        let mut room = 0;
        let mut place: *mut c_void = ptr::null_mut();
        // SAFETY: the decoder is valid, and there are places for the size and the address.
        unsafe { context.GetDecoderBuffer(&self.decoder, kind, &raw mut room, &raw mut place) }
            .map_err(failed("GetDecoderBuffer"))?;
        let fits = !place.is_null() && bytes.len() <= room as usize;
        if fits {
            // SAFETY: the buffer has so much room, and no one else writes to it before it is released.
            unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), place.cast::<u8>(), bytes.len()) };
        }
        // SAFETY: the buffer was got above, and its address is not used any more.
        unsafe { context.ReleaseDecoderBuffer(&self.decoder, kind) }.map_err(failed("ReleaseDecoderBuffer"))?;
        if !fits {
            return Err(refused(format_args!(
                "{} bytes of a picture do not fit into a buffer of {room}",
                bytes.len()
            )));
        }
        Ok(D3D11_VIDEO_DECODER_BUFFER_DESC {
            BufferType: kind,
            DataSize: bytes.len() as u32,
            ..D3D11_VIDEO_DECODER_BUFFER_DESC::default()
        })
    }

    /// Waits for the picture and copies the part of it that is shown.
    pub(super) fn read(&self, surface: u8, shown: &ShownPicture) -> Result<Frame> {
        let context = &self.device.context;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: both textures belong to the device and have layers of the same size and format; the surface is one of them.
        unsafe {
            context.CopySubresourceRegion(&self.staging, 0, 0, 0, 0, &self.texture, surface.into(), None);
            context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&raw mut mapped))
                .map_err(failed("Map"))?;
        }
        let pitch = mapped.RowPitch as usize;
        let rows = self.rows as usize;
        let frame = if mapped.pData.is_null() {
            Err(refused("the picture has no address"))
        } else {
            // SAFETY: a texture of these formats has its rows of chroma, half as many, behind those of luma, all of the same
            // length, and stays mapped until the slice is out of use.
            let bytes = unsafe { slice::from_raw_parts(mapped.pData.cast::<u8>(), pitch * (rows + rows / 2)) };
            let picture = MappedPicture {
                bytes,
                format: self.format.format,
                luma: PlanePlace { offset: 0, pitch },
                chroma: PlanePlace {
                    offset: pitch * rows,
                    pitch,
                },
            };
            picture.shown_part(shown)
        };
        // SAFETY: the texture was mapped above.
        unsafe { context.Unmap(&self.staging, 0) };
        frame
    }
}

/// How the driver decodes such pictures from the stream itself.
fn config_for(
    device: &Device,
    wanted: &D3D11_VIDEO_DECODER_DESC,
    format: &StreamFormat,
) -> Result<D3D11_VIDEO_DECODER_CONFIG> {
    let (width, height) = format.size;
    let refuses = || {
        refused(format_args!(
            "{} takes no pictures of {width}x{height} of this codec",
            device.driver()
        ))
    };
    if !device.profiles().contains(&wanted.Guid) || !device.takes(format.profile, format.format) {
        return Err(refuses());
    }
    // SAFETY: the structure lives until the call is over.
    let count = unsafe { device.video.GetVideoDecoderConfigCount(ptr::from_ref(wanted)) };
    for index in 0..count.map_err(failed("GetVideoDecoderConfigCount"))? {
        let mut config = D3D11_VIDEO_DECODER_CONFIG::default();
        // SAFETY: both structures live until the call is over, and the number is below the count.
        let found = unsafe {
            device
                .video
                .GetVideoDecoderConfig(ptr::from_ref(wanted), index, &raw mut config)
        };
        if found.is_ok()
            && config.ConfigBitstreamRaw == format.profile.raw_bitstream()
            && config.guidConfigBitstreamEncryption == NO_ENCRYPTION
        {
            return Ok(config);
        }
    }
    Err(refuses())
}

fn new_texture(device: &Device, wanted: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
    let mut texture = None;
    // SAFETY: the structure lives until the call is over, and there is a place for the texture.
    unsafe {
        device
            .device
            .CreateTexture2D(ptr::from_ref(wanted), None, Some(&raw mut texture))
    }
    .map_err(failed("CreateTexture2D"))?;
    made("CreateTexture2D", texture)
}

fn new_view(
    device: &Device,
    texture: &ID3D11Texture2D,
    profile: GUID,
    layer: u32,
) -> Result<ID3D11VideoDecoderOutputView> {
    let wanted = D3D11_VIDEO_DECODER_OUTPUT_VIEW_DESC {
        DecodeProfile: profile,
        ViewDimension: D3D11_VDOV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_VIDEO_DECODER_OUTPUT_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_VDOV { ArraySlice: layer },
        },
    };
    let mut view = None;
    // SAFETY: the texture has the layer, the structure lives until the call is over, and there is a place for the view.
    unsafe {
        device
            .video
            .CreateVideoDecoderOutputView(texture, &raw const wanted, Some(&raw mut view))
    }
    .map_err(failed("CreateVideoDecoderOutputView"))?;
    made("CreateVideoDecoderOutputView", view)
}
