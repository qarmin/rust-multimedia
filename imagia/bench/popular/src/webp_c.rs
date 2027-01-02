//! libwebp through its C interface.
#![allow(unsafe_code)]

use std::ffi::c_int;

use libwebp_sys as c;

use crate::Result;

pub fn decode(bytes: &[u8], (width, height): (u32, u32), rgba: bool) -> Vec<u8> {
    let channels = if rgba { 4 } else { 3 };
    let stride = width as usize * channels;
    let mut out = vec![0; stride * height as usize];
    // SAFETY: both ranges are valid for the lengths given.
    let written = unsafe {
        if rgba {
            c::WebPDecodeRGBAInto(
                bytes.as_ptr(),
                bytes.len(),
                out.as_mut_ptr(),
                out.len(),
                stride as c_int,
            )
        } else {
            c::WebPDecodeRGBInto(
                bytes.as_ptr(),
                bytes.len(),
                out.as_mut_ptr(),
                out.len(),
                stride as c_int,
            )
        }
    };
    assert!(!written.is_null(), "libwebp refused the file");
    out
}

/// `quality` for the lossy format, `None` for lossless with the default effort of `cwebp`.
pub fn encode(rgb: &[u8], width: u32, height: u32, quality: Option<u8>) -> Result<Vec<u8>> {
    // SAFETY: the structures are initialised by the library before use, the writer outlives the picture and both are freed below.
    unsafe {
        let mut config = std::mem::zeroed::<c::WebPConfig>();
        let mut picture = std::mem::zeroed::<c::WebPPicture>();
        if !c::WebPInitConfig(&raw mut config) || !c::WebPPictureInit(&raw mut picture) {
            return Err("libwebp version mismatch".into());
        }
        config.lossless = c_int::from(quality.is_none());
        if let Some(quality) = quality {
            config.quality = f32::from(quality);
        }
        picture.use_argb = config.lossless;
        picture.width = width as c_int;
        picture.height = height as c_int;
        let mut writer = std::mem::zeroed::<c::WebPMemoryWriter>();
        c::WebPMemoryWriterInit(&raw mut writer);
        picture.writer = Some(c::WebPMemoryWrite);
        picture.custom_ptr = (&raw mut writer).cast();
        let done = c::WebPPictureImportRGB(&raw mut picture, rgb.as_ptr(), width as c_int * 3) != 0
            && c::WebPEncode(&raw const config, &raw mut picture) != 0;
        let file = if done {
            std::slice::from_raw_parts(writer.mem, writer.size).to_vec()
        } else {
            Vec::new()
        };
        c::WebPPictureFree(&raw mut picture);
        c::WebPMemoryWriterClear(&raw mut writer);
        if done {
            Ok(file)
        } else {
            Err("libwebp failed to encode".into())
        }
    }
}
