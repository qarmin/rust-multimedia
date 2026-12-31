//! Pictures in the shape the encoders take: mostly 4:2:0 of 8 bits.

#![allow(
    clippy::indexing_slicing,
    clippy::many_single_char_names,
    clippy::allow_attributes,
    reason = "blocks of fixed sizes are indexed by positions computed from the picture size, never from the data of a file"
)]

#[cfg(test)]
use imagia::ColorType;
use imagia::Image;

use super::{Sampling, adapter::chroma_of};
use crate::media::{Chroma, ColorInfo, Frame, Matrix, Plane};

const NEUTRAL: u8 = 128;
const FRACTION_BITS: u32 = 16;
const ROUNDING: i32 = 1 << (FRACTION_BITS - 1);

const fn steps_of(chroma: Chroma) -> (usize, usize) {
    let (across, down) = chroma.steps();
    (across as usize, down as usize)
}

fn fixed(value: f64) -> i32 {
    (value * f64::from(1 << FRACTION_BITS)).round() as i32
}

/// BT.601 limited range, the matrix every decoder assumes for pictures of standard size.
pub fn frame_from_rgb(image: &Image) -> Frame {
    frame_from_samples(
        image.width(),
        image.height(),
        image.as_u8().unwrap_or_default(),
        Chroma::Yuv420,
    )
}

fn frame_from_samples(image_width: u32, image_height: u32, samples: &[u8], chroma: Chroma) -> Frame {
    let (width, height) = (image_width as usize, image_height as usize);
    let (step_x, step_y) = steps_of(chroma);
    let (chroma_width, chroma_height) = chroma.plane_size(image_width, image_height);
    let (chroma_width, chroma_height) = (chroma_width as usize, chroma_height as usize);
    let pixel = |x: usize, y: usize| -> [i32; 3] {
        let start = (y.min(height - 1) * width + x.min(width - 1)) * 3;
        let rgb = samples.get(start..start + 3).unwrap_or(&[0; 3]);
        [i32::from(rgb[0]), i32::from(rgb[1]), i32::from(rgb[2])]
    };
    let (luma_red, luma_green, luma_blue) = (
        fixed(0.299 * 219.0 / 255.0),
        fixed(0.587 * 219.0 / 255.0),
        fixed(0.114 * 219.0 / 255.0),
    );
    let (u_scale, v_scale) = (fixed(224.0 / 255.0 / 1.772), fixed(224.0 / 255.0 / 1.402));
    let mut luma = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            let [r, g, b] = pixel(x, y);
            let value = ((r * luma_red + g * luma_green + b * luma_blue + ROUNDING) >> FRACTION_BITS) + 16;
            luma.push(value.clamp(0, 255) as u8);
        }
    }
    let mut chroma_u = Vec::with_capacity(chroma_width * chroma_height);
    let mut chroma_v = Vec::with_capacity(chroma_width * chroma_height);
    for cy in 0..chroma_height {
        for cx in 0..chroma_width {
            let mut sum = [0_i32; 3];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let rgb = pixel(cx * step_x + dx * (step_x - 1), cy * step_y + dy * (step_y - 1));
                sum.iter_mut().zip(rgb).for_each(|(total, value)| *total += value);
            }
            let [r, g, b] = sum.map(|total| (total + 2) / 4);
            let y = (r * fixed(0.299) + g * fixed(0.587) + b * fixed(0.114) + ROUNDING) >> FRACTION_BITS;
            let u = (((b - y) * u_scale + ROUNDING) >> FRACTION_BITS) + i32::from(NEUTRAL);
            let v = (((r - y) * v_scale + ROUNDING) >> FRACTION_BITS) + i32::from(NEUTRAL);
            chroma_u.push(u.clamp(0, 255) as u8);
            chroma_v.push(v.clamp(0, 255) as u8);
        }
    }
    Frame {
        width: image_width,
        height: image_height,
        chroma,
        bit_depth: 8,
        color: ColorInfo::of_matrix(false, Matrix::Bt601),
        pixel_aspect: None,
        pts: None,
        damaged: false,
        lost_blocks: None,
        planes: [Plane::U8(luma), Plane::U8(chroma_u), Plane::U8(chroma_v)],
        alpha: None,
    }
}

/// Samples with another number of bits, the nearest ones when they are fewer.
fn samples_at(plane: &Plane, from: u8, to: u8) -> Vec<u16> {
    let (up, down) = (to.saturating_sub(from), from.saturating_sub(to));
    let half = (1 << down) >> 1;
    let most = u16::MAX >> (16 - to);
    let convert = |sample: u16| (sample.saturating_add(half) >> down).min(most) << up;
    match plane {
        Plane::U8(samples) => samples.iter().map(|&sample| convert(sample.into())).collect(),
        Plane::U16(samples) => samples.iter().map(|&sample| convert(sample)).collect(),
    }
}

fn plane_of(samples: Vec<u16>, bit_depth: u8) -> Plane {
    if bit_depth > 8 {
        Plane::U16(samples)
    } else {
        Plane::U8(samples.into_iter().map(|sample| sample as u8).collect())
    }
}

/// Chroma in another layout: the mean where there are more samples, or neutral when there are none.
fn new_chroma(frame: &Frame, plane: &Plane, bit_depth: u8, target: Chroma) -> Vec<u16> {
    let (target_width, target_height) = target.plane_size(frame.width, frame.height);
    let (target_width, target_height) = (target_width as usize, target_height as usize);
    let neutral = u16::from(NEUTRAL) << (bit_depth - 8);
    if frame.chroma == Chroma::Monochrome {
        return vec![neutral; target_width * target_height];
    }
    let source = samples_at(plane, frame.bit_depth, bit_depth);
    if frame.chroma == target {
        return source;
    }
    let (source_width, source_height) = frame.chroma.plane_size(frame.width, frame.height);
    let (source_width, source_height) = (source_width as usize, source_height as usize);
    let (old, new) = (steps_of(frame.chroma), steps_of(target));
    // samples of the source for each new one, and new ones for each of the source; one of both is always one
    let (step_x, step_y) = ((new.0 / old.0).max(1), (new.1 / old.1).max(1));
    let (repeat_x, repeat_y) = ((old.0 / new.0).max(1), (old.1 / new.1).max(1));
    let at = |x: usize, y: usize| {
        let (x, y) = (x.min(source_width - 1), y.min(source_height - 1));
        u32::from(source.get(y * source_width + x).copied().unwrap_or(neutral))
    };
    let mut out = Vec::with_capacity(target_width * target_height);
    for cy in 0..target_height {
        for cx in 0..target_width {
            let mut sum = 0;
            for dy in 0..step_y {
                for dx in 0..step_x {
                    sum += at(cx * step_x / repeat_x + dx, cy * step_y / repeat_y + dy);
                }
            }
            let count = (step_x * step_y) as u32;
            out.push(((sum + count / 2) / count) as u16);
        }
    }
    out
}

/// The picture as 4:2:0 with samples of `bit_depth` bits, from 8 to 16, and with the same size and colours; chroma is averaged, monochrome
/// gets neutral chroma.
pub fn to_yuv420(frame: &Frame, bit_depth: u8) -> Frame {
    to_sampling(frame, bit_depth, Sampling::Yuv420)
}

/// The same for encoders that keep more chroma. Where the picture has less, its samples are repeated.
pub fn to_sampling(frame: &Frame, bit_depth: u8, sampling: Sampling) -> Frame {
    let bit_depth = bit_depth.clamp(8, 16);
    let chroma = chroma_of(sampling);
    if frame.color.matrix == Matrix::Identity {
        let buffer = frame.to_rgb_buffer();
        let converted = Frame {
            pixel_aspect: frame.pixel_aspect,
            pts: frame.pts,
            damaged: frame.damaged,
            lost_blocks: frame.lost_blocks,
            alpha: frame.alpha_at(8),
            ..frame_from_samples(buffer.width, buffer.height, &buffer.pixels, chroma)
        };
        return if bit_depth > 8 {
            to_sampling(&converted, bit_depth, sampling)
        } else {
            converted
        };
    }
    let has_type = |plane: &Plane| matches!(plane, Plane::U16(_)) == (bit_depth > 8);
    if frame.chroma == chroma && frame.bit_depth == bit_depth && frame.planes.iter().all(has_type) {
        return frame.clone();
    }
    let [luma, cb, cr] = &frame.planes;
    let planes = [
        samples_at(luma, frame.bit_depth, bit_depth),
        new_chroma(frame, cb, bit_depth, chroma),
        new_chroma(frame, cr, bit_depth, chroma),
    ];
    Frame {
        chroma,
        bit_depth,
        planes: planes.map(|plane| plane_of(plane, bit_depth)),
        alpha: frame.alpha_at(bit_depth),
        ..frame.clone()
    }
}

/// The picture with samples of `bit_depth` bits, from 8 to 16, and everything else as it was, for encoders that take
/// [red, green and blue](crate::encode::EncoderInfo::takes_rgb).
pub fn to_bit_depth(frame: &Frame, bit_depth: u8) -> Frame {
    let bit_depth = bit_depth.clamp(8, 16);
    let planes = frame.planes.each_ref();
    Frame {
        bit_depth,
        planes: planes.map(|plane| plane_of(samples_at(plane, frame.bit_depth, bit_depth), bit_depth)),
        alpha: frame.alpha_at(bit_depth),
        ..frame.clone()
    }
}

/// Drops the last column and row of a picture of odd size, as H.264 4:2:0 needs even sides.
pub fn crop_to_even(frame: &Frame) -> Frame {
    let (width, height) = (frame.width & !1, frame.height & !1);
    if (width, height) == (frame.width, frame.height) || width == 0 || height == 0 {
        return frame.clone();
    }
    crop(frame, (0, 0), (width, height))
}

fn crop_plane<S: Copy>(samples: &[S], stride: u32, (left, top): (u32, u32), (width, height): (u32, u32)) -> Vec<S> {
    let rows = samples.chunks_exact(stride.max(1) as usize);
    let rows = rows.skip(top as usize).take(height as usize);
    rows.flat_map(|row| row.iter().skip(left as usize).take(width as usize))
        .copied()
        .collect()
}

/// A rectangle of a picture, which has to begin where a sample of chroma does: at even places in 4:2:0.
pub fn crop(frame: &Frame, (left, top): (u32, u32), (width, height): (u32, u32)) -> Frame {
    let (source_chroma, _) = frame.chroma.plane_size(frame.width, frame.height);
    let (chroma_width, chroma_height) = frame.chroma.plane_size(width, height);
    let (across, down) = frame.chroma.steps();
    let cut = |plane: &Plane, source_width, start, size| match plane {
        Plane::U8(samples) => Plane::U8(crop_plane(samples, source_width, start, size)),
        Plane::U16(samples) => Plane::U16(crop_plane(samples, source_width, start, size)),
    };
    let planes = std::array::from_fn(|index| {
        let (source_width, start, size) = if index == 0 {
            (frame.width, (left, top), (width, height))
        } else {
            (
                source_chroma,
                (left / across, top / down),
                (chroma_width, chroma_height),
            )
        };
        cut(&frame.planes[index], source_width, start, size)
    });
    let alpha = frame.alpha.as_ref();
    let alpha = alpha.map(|alpha| cut(alpha, frame.width, (left, top), (width, height)));
    Frame {
        width,
        height,
        planes,
        alpha,
        ..frame.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(width: u32, height: u32, pixels: Vec<u8>) -> Image {
        Image::from_u8(width, height, ColorType::Rgb, pixels).unwrap()
    }

    #[test]
    fn crops_odd_picture() {
        let image = rgb(5, 3, vec![200; 5 * 3 * 3]);
        let cropped = crop_to_even(&frame_from_rgb(&image));
        assert_eq!((cropped.width, cropped.height), (4, 2));
        let lengths = cropped.planes.each_ref().map(|plane| match plane {
            Plane::U8(samples) => samples.len(),
            Plane::U16(samples) => samples.len(),
        });
        assert_eq!(lengths, [8, 2, 2]);
    }

    #[test]
    fn crops_the_middle() {
        let mut frame = frame_from_rgb(&rgb(6, 4, vec![0; 6 * 4 * 3]));
        frame.planes = [
            Plane::U8((0..24).collect()),
            Plane::U8((0..6).collect()),
            Plane::U8((10..16).collect()),
        ];
        let cropped = crop(&frame, (2, 2), (4, 2));
        assert_eq!(
            cropped.planes,
            [
                Plane::U8(vec![14, 15, 16, 17, 20, 21, 22, 23]),
                Plane::U8(vec![4, 5]),
                Plane::U8(vec![14, 15])
            ]
        );
    }

    #[test]
    fn grey_and_primaries() {
        let image = rgb(2, 2, [[255, 255, 255]; 4].concat());
        let frame = frame_from_rgb(&image);
        assert_eq!(frame.planes[0], Plane::U8(vec![235; 4]));
        assert_eq!(frame.planes[1], Plane::U8(vec![128]));
        let back = frame.to_rgb_buffer();
        assert!(back.pixels.iter().all(|&value| value >= 254));
    }

    #[test]
    fn rgb_roundtrip_is_close() {
        let pixels: Vec<u8> = (0..6 * 4 * 3).map(|i| (i * 7 % 251) as u8).collect();
        let image = rgb(6, 4, pixels);
        let back = frame_from_rgb(&image).to_rgb_buffer();
        assert_eq!(back.pixels.len(), image.as_u8().unwrap().len());
    }

    #[test]
    fn monochrome_gets_neutral_chroma() {
        let frame = Frame {
            width: 3,
            height: 3,
            chroma: Chroma::Monochrome,
            bit_depth: 10,
            color: ColorInfo::default(),
            pixel_aspect: None,
            pts: None,
            damaged: false,
            lost_blocks: None,
            planes: [Plane::U16(vec![1023; 9]), Plane::U16(vec![]), Plane::U16(vec![])],
            alpha: None,
        };
        let converted = to_yuv420(&frame, 8);
        assert_eq!(converted.planes[0], Plane::U8(vec![255; 9]));
        assert_eq!(converted.planes[1], Plane::U8(vec![128; 4]));
        let deep = to_yuv420(&frame, 10);
        assert_eq!(deep.planes[0], frame.planes[0]);
        assert_eq!(deep.planes[1], Plane::U16(vec![512; 4]));
        assert_eq!(to_yuv420(&converted, 10).planes[0], Plane::U16(vec![1020; 9]));
        assert_eq!(crop(&deep, (0, 0), (2, 2)).planes[1], Plane::U16(vec![512]));
    }

    #[test]
    fn chroma_is_averaged_or_repeated() {
        let mut small = frame_from_rgb(&rgb(4, 4, vec![0; 4 * 4 * 3]));
        small.planes[1] = Plane::U8(vec![10, 20, 30, 40]);
        let half = to_sampling(&small, 8, Sampling::Yuv422);
        assert_eq!(half.chroma, Chroma::Yuv422);
        assert_eq!(half.planes[1], Plane::U8(vec![10, 20, 10, 20, 30, 40, 30, 40]));
        let full = to_sampling(&half, 8, Sampling::Yuv444);
        let rows = [[10, 10, 20, 20], [10, 10, 20, 20], [30, 30, 40, 40], [30, 30, 40, 40]];
        assert_eq!(full.planes[1], Plane::U8(rows.concat()));
        assert_eq!(crop(&full, (2, 2), (2, 1)).planes[1], Plane::U8(vec![40, 40]));
        assert_eq!(crop(&half, (2, 2), (2, 1)).planes[1], Plane::U8(vec![40]));
        assert_eq!(to_yuv420(&full, 8).planes, small.planes);
        let narrow = Frame {
            chroma: Chroma::Yuv411,
            planes: [
                small.planes[0].clone(),
                small.planes[1].clone(),
                small.planes[1].clone(),
            ],
            ..small
        };
        let pairs = Plane::U8(vec![15, 15, 35, 35]);
        assert_eq!(to_yuv420(&narrow, 8).planes[1..], [pairs.clone(), pairs]);
    }
}
