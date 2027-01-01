//! What the other libraries are asked to do: the same output from the same bytes, each through its documented interface with a new buffer.

use std::io::Cursor;

use turbojpeg::{Compressor, Decompressor, PixelFormat, Subsamp};
use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

use crate::{Result, cases::Chroma};

pub fn zune_jpeg(bytes: &[u8], space: ColorSpace) -> Result<Vec<u8>> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(space);
    Ok(zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options).decode()?)
}

pub fn jpeg_decoder(bytes: &[u8]) -> Result<Vec<u8>> {
    Ok(jpeg_decoder::Decoder::new(bytes).decode()?)
}

pub fn turbo_decode(bytes: &[u8], format: PixelFormat) -> Result<Vec<u8>> {
    let mut decoder = Decompressor::new()?;
    let header = decoder.read_header(bytes)?;
    let pitch = header.width * format.size();
    let mut pixels = vec![0; pitch * header.height];
    decoder.decompress(
        bytes,
        turbojpeg::Image {
            pixels: pixels.as_mut_slice(),
            width: header.width,
            pitch,
            height: header.height,
            format,
        },
    )?;
    Ok(pixels)
}

pub struct TurboSettings {
    pub quality: u8,
    pub chroma: Chroma,
    pub progressive: bool,
}

pub fn turbo_encode(pixels: &[u8], width: u32, height: u32, settings: &TurboSettings) -> Result<Vec<u8>> {
    let (format, subsampling) = match settings.chroma {
        Chroma::Gray => (PixelFormat::GRAY, Subsamp::Gray),
        Chroma::S444 => (PixelFormat::RGB, Subsamp::None),
        Chroma::S422 => (PixelFormat::RGB, Subsamp::Sub2x1),
        Chroma::S420 => (PixelFormat::RGB, Subsamp::Sub2x2),
    };
    let mut encoder = Compressor::new()?;
    encoder.set_quality(i32::from(settings.quality))?;
    encoder.set_subsamp(subsampling)?;
    encoder.set_progressive(settings.progressive)?;
    let image = turbojpeg::Image {
        pixels,
        width: width as usize,
        pitch: width as usize * format.size(),
        height: height as usize,
        format,
    };
    Ok(encoder.compress_to_vec(image)?)
}

pub fn jpeg_encoder(rgb: &[u8], width: u32, height: u32, quality: u8, chroma: Chroma) -> Result<Vec<u8>> {
    use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
    let mut out = Vec::new();
    let mut encoder = Encoder::new(&mut out, quality);
    encoder.set_sampling_factor(match chroma {
        Chroma::S420 => SamplingFactor::R_4_2_0,
        Chroma::S422 => SamplingFactor::R_4_2_2,
        Chroma::S444 | Chroma::Gray => SamplingFactor::R_4_4_4,
    });
    encoder.encode(rgb, width as u16, height as u16, ColorType::Rgb)?;
    Ok(out)
}

pub fn png_decode(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info()?;
    let mut out = vec![0; reader.output_buffer_size().ok_or("picture too large")?];
    reader.next_frame(&mut out)?;
    Ok(out)
}

pub fn zune_png(bytes: &[u8]) -> Result<Vec<u8>> {
    zune_png::PngDecoder::new(ZCursor::new(bytes))
        .decode_raw()
        .map_err(|e| format!("{e:?}").into())
}

pub fn png_encode(
    pixels: &[u8],
    (width, height): (u32, u32),
    color: png::ColorType,
    compression: png::Compression,
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(color);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(compression);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(pixels)?;
    writer.finish()?;
    Ok(out)
}

pub fn image_webp_decode(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut decoder = image_webp::WebPDecoder::new(Cursor::new(bytes))?;
    let mut out = vec![0; decoder.output_buffer_size().ok_or("picture too large")?];
    decoder.read_image(&mut out)?;
    Ok(out)
}

/// `quality` for the lossy format, `None` for lossless.
pub fn image_webp_encode(rgb: &[u8], width: u32, height: u32, quality: Option<u8>) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = image_webp::WebPEncoder::new(&mut out);
    if let Some(quality) = quality {
        let mut params = image_webp::EncoderParams::default();
        params.use_lossy = true;
        params.lossy_quality = quality;
        encoder.set_params(params);
    }
    encoder.encode(rgb, width, height, image_webp::ColorType::Rgb8)?;
    Ok(out)
}

/// The first frame as RGBA.
pub fn gif_decode(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    options.set_memory_limit(gif::MemoryLimit::Unlimited);
    let mut decoder = options.read_info(bytes)?;
    let frame = decoder.read_next_frame()?.ok_or("no frame")?;
    Ok(frame.buffer.to_vec())
}
