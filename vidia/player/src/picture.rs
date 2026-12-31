//! Decoded pictures as the window takes them: 8 bit planes, converted to RGB on the GPU.

use vidia::media::{Chroma, ColorInfo, Frame, Matrix, Orientation, Plane, Rotation};
use zelazo::video::{ColorMatrix, Orientation as ShownAs, PixelFormat, Rotation as Turn, VideoError, VideoFrame};

/// Above this height video without colour information is taken for HD and thus BT.709, as `Frame::to_rgb` does.
const MAX_SD_HEIGHT: u32 = 576;
const OPAQUE: u8 = 255;

/// `None` for the conversions the window does not know.
fn color_matrix(color: ColorInfo, height: u32) -> Option<ColorMatrix> {
    let hd = match color.matrix {
        Matrix::Bt709 => true,
        Matrix::Bt601 => false,
        Matrix::Unspecified => height > MAX_SD_HEIGHT,
        Matrix::Bt2020 | Matrix::Identity => return None,
    };
    Some(match (hd, color.full_range) {
        (true, true) => ColorMatrix::Bt709Full,
        (true, false) => ColorMatrix::Bt709Limited,
        (false, true) => ColorMatrix::Bt601Full,
        (false, false) => ColorMatrix::Bt601Limited,
    })
}

fn append_plane(plane: &Plane, bit_depth: u8, bytes: &mut Vec<u8>) {
    match plane {
        Plane::U8(samples) => bytes.extend_from_slice(samples),
        Plane::U16(samples) => {
            let shift = bit_depth.saturating_sub(8);
            bytes.extend(samples.iter().map(|&sample| (sample >> shift) as u8));
        }
    }
}

fn planar(frame: &Frame, matrix: ColorMatrix) -> Result<VideoFrame, VideoError> {
    let format = match frame.chroma {
        // grey pictures of the window are full range only, neutral chroma keeps the range right
        Chroma::Monochrome | Chroma::Yuv420 => PixelFormat::I420,
        Chroma::Yuv422 => PixelFormat::I422,
        Chroma::Yuv444 => PixelFormat::I444,
        Chroma::Yuv440 | Chroma::Yuv411 | Chroma::Yuv410 => return rgba(frame),
    };
    let size = zelazo::video::byte_len(format, frame.width, frame.height);
    let mut bytes = Vec::with_capacity(size);
    for plane in &frame.planes {
        append_plane(plane, frame.bit_depth, &mut bytes);
    }
    if frame.chroma == Chroma::Monochrome {
        const NEUTRAL: u8 = 128;
        bytes.resize(size, NEUTRAL);
    }
    Ok(VideoFrame::new(format, frame.width, frame.height, bytes)?.with_matrix(matrix))
}

fn rgba(frame: &Frame) -> Result<VideoFrame, VideoError> {
    let rgb = frame.to_rgb_buffer();
    let pixels = rgb.pixels.as_chunks::<3>().0;
    let bytes = pixels.iter().flat_map(|&[r, g, b]| [r, g, b, OPAQUE]).collect();
    VideoFrame::rgba(rgb.width, rgb.height, bytes)
}

const fn turned(orientation: Orientation) -> ShownAs {
    ShownAs {
        rotation: match orientation.rotation {
            Rotation::None => Turn::Upright,
            Rotation::Clockwise90 => Turn::Clockwise90,
            Rotation::Half => Turn::Clockwise180,
            Rotation::Clockwise270 => Turn::Clockwise270,
        },
        mirrored: orientation.mirrored,
    }
}

pub fn to_video_frame(frame: &Frame, orientation: Orientation) -> Result<VideoFrame, VideoError> {
    let shown = match color_matrix(frame.color, frame.height) {
        Some(matrix) => planar(frame, matrix)?,
        None => rgba(frame)?,
    };
    Ok(shown.with_orientation(turned(orientation)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE_10_BIT: u16 = 940;

    fn white(chroma: Chroma, matrix: Matrix) -> Frame {
        let (width, height) = (5, 3);
        let (chroma_width, chroma_height) = chroma.plane_size(width, height);
        let neutral = Plane::U16(vec![512; (chroma_width * chroma_height) as usize]);
        Frame {
            width,
            height,
            chroma,
            bit_depth: 10,
            color: ColorInfo::of_matrix(false, matrix),
            pixel_aspect: None,
            pts: None,
            damaged: false,
            lost_blocks: None,
            planes: [Plane::U16(vec![WHITE_10_BIT; 15]), neutral.clone(), neutral],
            alpha: None,
        }
    }

    #[test]
    fn white_of_every_layout_is_white() {
        for chroma in [
            Chroma::Monochrome,
            Chroma::Yuv420,
            Chroma::Yuv422,
            Chroma::Yuv440,
            Chroma::Yuv444,
            Chroma::Yuv411,
            Chroma::Yuv410,
        ] {
            for matrix in [Matrix::Bt709, Matrix::Bt2020] {
                let shown = to_video_frame(&white(chroma, matrix), Orientation::turned(Rotation::Clockwise90)).unwrap();
                assert_eq!(shown.displayed_size(), (3, 5));
                assert!(
                    shown.rgba8().iter().all(|&value| value >= 254),
                    "{chroma:?} {matrix:?}: {:?}",
                    shown.rgba8()
                );
            }
        }
    }
}
