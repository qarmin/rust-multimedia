//! A decoder of NVDEC with its surfaces, which are numbers from 0.

use std::{ffi::c_int, ptr, sync::Arc};

use super::library::{CUvideodecoder, Functions, functions};
use crate::{
    decoders::common::error::Result,
    hw::{
        decoder::refused,
        frames::{Format, MappedPicture, PlanePlace},
        nvidia::{
            cuda::Device,
            ffi::{
                CUDA_SUCCESS, CUVIDDECODECAPS, CUVIDDECODECREATEINFO, CUVIDGETDECODESTATUS, CUVIDPICPARAMS,
                CUVIDPROCPARAMS, cudaVideoChromaFormat_420, cudaVideoCodec, cudaVideoCreate_PreferCUVID,
                cudaVideoDeinterlaceMode_Weave, cudaVideoSurfaceFormat, cudaVideoSurfaceFormat_NV12,
                cudaVideoSurfaceFormat_P016, cuvidDecodeStatus_Error, cuvidDecodeStatus_Error_Concealed,
            },
        },
        plain::Plain,
    },
};

const MACROBLOCK: u32 = 16;
const MACROBLOCK_AREA: u64 = 256;
/// NVDEC takes units behind such a code.
const START_CODE: [u8; 3] = [0, 0, 1];

/// What a stream asks of a decoder. A new one is made when it changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StreamFormat {
    pub(super) codec: cudaVideoCodec,
    /// Of the coded picture.
    pub(super) size: (u32, u32),
    pub(super) format: Format,
    pub(super) surfaces: u32,
}

const fn bits_above_8(format: Format) -> u32 {
    match format {
        Format::Nv12 => 0,
        Format::P010 => 2,
    }
}

const fn output_of(format: Format) -> cudaVideoSurfaceFormat {
    match format {
        Format::Nv12 => cudaVideoSurfaceFormat_NV12,
        // the 10 bits are the upper ones there too
        Format::P010 => cudaVideoSurfaceFormat_P016,
    }
}

/// What the device says about a codec, `None` when it does not decode it.
pub(super) fn capabilities(device: &Device, codec: cudaVideoCodec, format: Format) -> Result<Option<CUVIDDECODECAPS>> {
    let functions = functions()?;
    let _current = device.enter()?;
    let mut capabilities = CUVIDDECODECAPS::zeroed();
    capabilities.eCodecType = codec;
    capabilities.eChromaFormat = cudaVideoChromaFormat_420;
    capabilities.nBitDepthMinus8 = bits_above_8(format);
    // SAFETY: the structure is valid, and a context is current.
    let status = unsafe { (functions.capabilities)(&raw mut capabilities) };
    device.check(status, "cuvidGetDecoderCaps")?;
    let has_output = u32::from(capabilities.nOutputFormatMask) >> output_of(format) & 1 == 1;
    Ok((capabilities.bIsSupported != 0 && has_output).then_some(capabilities))
}

/// A picture for the driver with its part of the stream.
pub(super) struct Submission {
    pub(super) parameters: CUVIDPICPARAMS,
    data: Vec<u8>,
    offsets: Vec<u32>,
}

impl Submission {
    pub(super) fn new(surface: i32, (width, height): (u32, u32)) -> Self {
        let mut parameters = CUVIDPICPARAMS::zeroed();
        parameters.PicWidthInMbs = width.div_ceil(MACROBLOCK) as i32;
        parameters.FrameHeightInMbs = height.div_ceil(MACROBLOCK) as i32;
        parameters.CurrPicIdx = surface;
        Self {
            parameters,
            data: Vec::new(),
            offsets: Vec::new(),
        }
    }

    pub(super) fn add_unit(&mut self, unit: &[u8]) -> Result<()> {
        self.begin_slice()?;
        self.data.extend_from_slice(&START_CODE);
        self.data.extend_from_slice(unit);
        Ok(())
    }

    /// A frame of a codec without units.
    pub(super) fn add_frame(&mut self, frame: &[u8]) -> Result<()> {
        self.begin_slice()?;
        self.data.extend_from_slice(frame);
        Ok(())
    }

    fn begin_slice(&mut self) -> Result<()> {
        self.offsets.push(u32::try_from(self.data.len()).map_err(too_large)?);
        Ok(())
    }
}

fn too_large(_: std::num::TryFromIntError) -> crate::decoders::common::error::Error {
    refused("a picture has too much data")
}

pub(super) struct Session {
    device: Arc<Device>,
    functions: &'static Functions,
    decoder: CUvideodecoder,
    pub(super) format: StreamFormat,
}

// SAFETY: the pointer is only a handle, which may be used on any thread where its context is current.
unsafe impl Send for Session {}
// SAFETY: as above; the engine that owns the session makes one call at a time.
unsafe impl Sync for Session {}

impl Session {
    #[cfg_attr(
        windows,
        expect(clippy::useless_conversion, reason = "`unsigned long` has 32 bits there")
    )]
    pub(super) fn open(device: Arc<Device>, format: StreamFormat) -> Result<Self> {
        let functions = functions()?;
        // the chroma of a surface begins below an even number of rows
        let (width, height) = (format.size.0.next_multiple_of(2), format.size.1.next_multiple_of(2));
        let fits = capabilities(&device, format.codec, format.format)?.is_some_and(|most| {
            let blocks = u64::from(width) * u64::from(height) / MACROBLOCK_AREA;
            (u32::from(most.nMinWidth)..=most.nMaxWidth).contains(&width)
                && (u32::from(most.nMinHeight)..=most.nMaxHeight).contains(&height)
                && blocks <= u64::from(most.nMaxMBCount)
        });
        if !fits {
            return Err(refused(format_args!(
                "{} takes no pictures of {width}x{height} of this codec",
                device.name()
            )));
        }
        let too_large = |_| refused("pictures too large");
        let mut wanted = CUVIDDECODECREATEINFO::zeroed();
        wanted.CodecType = format.codec;
        wanted.ChromaFormat = cudaVideoChromaFormat_420;
        wanted.OutputFormat = output_of(format.format);
        wanted.DeinterlaceMode = cudaVideoDeinterlaceMode_Weave;
        wanted.ulCreationFlags = cudaVideoCreate_PreferCUVID.into();
        wanted.bitDepthMinus8 = bits_above_8(format.format).into();
        wanted.ulWidth = width.into();
        wanted.ulHeight = height.into();
        wanted.ulMaxWidth = width.into();
        wanted.ulMaxHeight = height.into();
        wanted.ulTargetWidth = width.into();
        wanted.ulTargetHeight = height.into();
        wanted.display_area.right = i16::try_from(width).map_err(too_large)?;
        wanted.display_area.bottom = i16::try_from(height).map_err(too_large)?;
        wanted.ulNumDecodeSurfaces = format.surfaces.into();
        wanted.ulNumOutputSurfaces = 1;
        let mut decoder = ptr::null_mut();
        {
            let _current = device.enter()?;
            // SAFETY: the structure is complete, and a context is current.
            let status = unsafe { (functions.create)(&raw mut decoder, &raw mut wanted) };
            device.check(status, "cuvidCreateDecoder")?;
        }
        Ok(Self {
            device,
            functions,
            decoder,
            format,
        })
    }

    pub(super) fn decode(&self, mut submission: Submission) -> Result<()> {
        let parameters = &mut submission.parameters;
        parameters.nBitstreamDataLen = u32::try_from(submission.data.len()).map_err(too_large)?;
        parameters.pBitstreamData = submission.data.as_ptr().cast();
        parameters.nNumSlices = u32::try_from(submission.offsets.len()).map_err(too_large)?;
        parameters.pSliceDataOffsets = submission.offsets.as_ptr().cast();
        let _current = self.device.enter()?;
        // SAFETY: the driver copies the data before it returns; both lists have the lengths told above.
        let status = unsafe { (self.functions.decode)(self.decoder, &raw mut *parameters) };
        self.device.check(status, "cuvidDecodePicture")
    }

    /// Waits for the picture and shows it to `look`, together with whether the driver decoded all of it. `memory` is only
    /// there to be used again.
    pub(super) fn look<T>(
        &self,
        surface: c_int,
        memory: &mut Vec<u8>,
        look: impl FnOnce(&MappedPicture<'_>, bool) -> Result<T>,
    ) -> Result<T> {
        let current = self.device.enter()?;
        let mut wanted = CUVIDPROCPARAMS::zeroed();
        // the rows of both fields stay as they are
        wanted.progressive_frame = 1;
        let (mut address, mut pitch) = (0, 0);
        // SAFETY: the surface belongs to the decoder, whose only output surface is free.
        let status =
            unsafe { (self.functions.map)(self.decoder, surface, &raw mut address, &raw mut pitch, &raw mut wanted) };
        self.device.check(status, "cuvidMapVideoFrame")?;
        let pitch = pitch as usize;
        let height = self.format.size.1.next_multiple_of(2) as usize;
        // SAFETY: the surface has the rows of luma and half as many of chroma behind them.
        let copied = unsafe { current.copy(address, pitch, height + height / 2, memory) };
        // SAFETY: it was mapped above.
        let status = unsafe { (self.functions.unmap)(self.decoder, address) };
        copied?;
        self.device.check(status, "cuvidUnmapVideoFrame")?;
        let picture = MappedPicture {
            bytes: memory,
            format: self.format.format,
            luma: PlanePlace { offset: 0, pitch },
            chroma: PlanePlace {
                offset: pitch * height,
                pitch,
            },
        };
        look(&picture, self.is_whole(surface))
    }

    /// Not every device and codec tells, and then nothing is known to be wrong.
    fn is_whole(&self, surface: c_int) -> bool {
        let mut found = CUVIDGETDECODESTATUS::zeroed();
        // SAFETY: the surface belongs to the decoder, and the caller made the context current.
        let status = unsafe { (self.functions.status)(self.decoder, surface, &raw mut found) };
        let is_damaged = [cuvidDecodeStatus_Error, cuvidDecodeStatus_Error_Concealed].contains(&found.decodeStatus);
        status != CUDA_SUCCESS || !is_damaged
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let Ok(_current) = self.device.enter() else { return };
        // SAFETY: the decoder was made with the session and nothing of it is mapped.
        unsafe { (self.functions.destroy)(self.decoder) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_get_start_codes() {
        let mut submission = Submission::new(3, (1920, 1080));
        submission.add_unit(&[0x65, 1]).unwrap();
        submission.add_unit(&[0x41, 2, 3]).unwrap();
        assert_eq!(submission.data, [0, 0, 1, 0x65, 1, 0, 0, 1, 0x41, 2, 3]);
        assert_eq!(submission.offsets, [0, 5]);
        let parameters = submission.parameters;
        assert_eq!(
            (
                parameters.CurrPicIdx,
                parameters.PicWidthInMbs,
                parameters.FrameHeightInMbs
            ),
            (3, 120, 68)
        );
    }
}
