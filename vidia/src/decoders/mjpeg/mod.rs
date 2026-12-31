//! Motion JPEG: every packet is a JPEG picture, or two of them with the lines of one field each. Pictures are decoded
//! by the `imagia` crate, whose strict mode finds scans that end too early.

#[cfg(all(test, feature = "containers"))]
mod corpus_tests;
use std::collections::VecDeque;

use imagia::{Decode, ErrorKind, Subsampling, YuvImage};

use crate::decoders::common::{
    VideoDecoder,
    error::{Error, Result},
    limits::Limits,
    media::{Chroma, ColorInfo, Frame, Matrix, Packet, Plane, VideoTrack},
};

const MARKER: u8 = 0xFF;
const START_OF_IMAGE: u8 = 0xD8;
const END_OF_IMAGE: u8 = 0xD9;
const START_OF_SCAN: u8 = 0xDA;

pub struct MjpegDecoder {
    limits: Limits,
    /// Height of the frame, by which a packet with two fields is told from one with a thumbnail behind the picture.
    height: u32,
    ready: VecDeque<Frame>,
}

/// Whether the `AVI1` segment of the first field says that its lines are the lower ones.
fn is_bottom_field(data: &[u8]) -> bool {
    const TAG_AT: usize = 6;
    const FIRST_FIELD_IS_BOTTOM: &[u8] = b"AVI1\x01";
    data.get(TAG_AT..)
        .is_some_and(|rest| rest.starts_with(FIRST_FIELD_IS_BOTTOM))
}

/// Position behind the end marker of the JPEG picture at the start of `data`.
fn image_end(data: &[u8]) -> Option<usize> {
    let mut position = 2;
    loop {
        let [MARKER, marker] = *data.get(position..)?.first_chunk::<2>()? else {
            return None;
        };
        position += match marker {
            END_OF_IMAGE => return Some(position + 2),
            MARKER => 1,
            0x01 | 0xD0..=0xD8 => 2,
            _ => {
                let length = data.get(position + 2..)?.first_chunk::<2>()?;
                2 + usize::from(u16::from_be_bytes(*length))
            }
        };
        if marker == START_OF_SCAN {
            position += entropy_coded_length(data.get(position..)?)?;
        }
    }
}

/// Bytes up to the next marker that is neither stuffing nor a restart.
fn entropy_coded_length(data: &[u8]) -> Option<usize> {
    data.array_windows()
        .position(|&[first, second]| first == MARKER && !matches!(second, 0 | 0xD0..=0xD7))
}

impl MjpegDecoder {
    pub fn new(video: &VideoTrack, limits: Limits) -> Self {
        Self {
            limits,
            height: video.height,
            ready: VecDeque::new(),
        }
    }

    /// Decodes a picture, damaged ones as far as possible.
    fn decode(&self, data: &[u8], offset: u64) -> (Option<YuvImage>, Result<()>) {
        let limits = imagia::Limits {
            max_pixels: self.limits.max_pixels,
            ..imagia::Limits::default()
        };
        let decode = || Decode::new(data).limits(limits).threads(1);
        match decode().strict(true).run_yuv() {
            Ok(image) => (Some(image), Ok(())),
            Err(error) => {
                let error = convert_error(&error, offset);
                (decode().partial(true).run_yuv().ok(), Err(error))
            }
        }
    }
}

impl VideoDecoder for MjpegDecoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        // an AVI file repeats the last picture for an empty chunk
        if packet.data.is_empty() {
            return Ok(());
        }
        let split = image_end(&packet.data).unwrap_or(packet.data.len());
        let (first, rest) = packet.data.split_at_checked(split).unwrap_or((&packet.data, &[]));
        let (image, mut result) = self.decode(first, packet.offset);
        let Some(image) = image else {
            return result;
        };
        let start = rest.array_windows().position(|pair| *pair == [MARKER, START_OF_IMAGE]);
        let second = start.and_then(|start| rest.get(start..));
        let is_field = image.layout.height < self.height && image.layout.height * 2 >= self.height;
        let image = match second.filter(|_| is_field) {
            Some(second) => {
                let end = image_end(second).unwrap_or(second.len());
                let offset = packet.offset + (packet.data.len() - second.len()) as u64;
                let (other, other_result) = self.decode(second.get(..end).unwrap_or(second), offset);
                result = result.and(other_result);
                match other {
                    Some(other) if other.layout == image.layout && is_bottom_field(first) => weave(&other, &image),
                    Some(other) if other.layout == image.layout => weave(&image, &other),
                    _ => image,
                }
            }
            None => image,
        };
        self.ready.push_back(convert_image(&image, packet.pts, result.is_err()));
        result
    }

    fn receive(&mut self) -> Option<Frame> {
        self.ready.pop_front()
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Puts the lines of two fields into one picture.
fn weave(top: &YuvImage, bottom: &YuvImage) -> YuvImage {
    let mut layout = top.layout.clone();
    let mut data = Vec::with_capacity(top.data.len() * 2);
    layout.height *= 2;
    for (index, plane) in layout.planes.iter_mut().enumerate() {
        let width = (plane.width as usize).max(1);
        let lines = |image: &YuvImage| image.plane(index).unwrap_or_default().to_vec();
        let (top, bottom) = (lines(top), lines(bottom));
        plane.offset = data.len();
        plane.height *= 2;
        for (top, bottom) in top.chunks(width).zip(bottom.chunks(width)) {
            data.extend_from_slice(top);
            data.extend_from_slice(bottom);
        }
    }
    YuvImage { layout, data }
}

fn convert_error(error: &imagia::Error, offset: u64) -> Error {
    match error.kind() {
        ErrorKind::Truncated => Error::Truncated {
            what: "JPEG picture",
            offset,
        },
        ErrorKind::Corrupt | ErrorKind::BadHeader | ErrorKind::UnknownFormat | ErrorKind::BadChecksum => {
            Error::Malformed {
                what: "JPEG picture",
                offset,
            }
        }
        _ => Error::Unsupported(format!("JPEG: {error}")),
    }
}

fn convert_image(image: &YuvImage, pts: Option<i64>, damaged: bool) -> Frame {
    let plane = |index| Plane::U8(image.plane(index).unwrap_or_default().to_vec());
    Frame {
        width: image.layout.width,
        height: image.layout.height,
        chroma: match image.layout.subsampling {
            None => Chroma::Monochrome,
            Some(Subsampling::S444) => Chroma::Yuv444,
            Some(Subsampling::S422) => Chroma::Yuv422,
            Some(Subsampling::S420) => Chroma::Yuv420,
        },
        bit_depth: 8,
        color: ColorInfo::of_matrix(true, Matrix::Bt601),
        pixel_aspect: None,
        pts,
        damaged,
        lost_blocks: None,
        planes: [plane(0), plane(1), plane(2)],
        alpha: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn end_of_a_picture_skips_segments_and_stuffing() {
        let mut data = vec![MARKER, START_OF_IMAGE];
        // an end marker inside a segment, such as that of a thumbnail
        data.extend([MARKER, 0xE1, 0, 4, MARKER, END_OF_IMAGE]);
        data.extend([
            MARKER,
            START_OF_SCAN,
            0,
            3,
            1,
            0x12,
            MARKER,
            0,
            MARKER,
            0xD0,
            0x34,
            MARKER,
            END_OF_IMAGE,
        ]);
        assert_eq!(image_end(&data), Some(data.len()));
        data.extend([0, 0]);
        assert_eq!(image_end(&data), Some(data.len() - 2));
        assert_eq!(image_end(data.get(..12).unwrap()), None);
    }
}
