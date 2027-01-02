//! Utilities for doing the YUV -> RGB conversion
//! The images are encoded in the Y'CbCr format as detailed here: <https://en.wikipedia.org/wiki/YCbCr>
//! so need to be converted to RGB to be displayed
//! To do the YUV -> RGB conversion we need to first decide how to map the yuv values to the pixels
//! The y buffer is the same size as the pixel buffer so that maps 1-1 but the
//! u and v buffers are half the size of the pixel buffer so we need to scale it up
//! The simple way to upscale is just to take each u/v value and associate it with the 4
//! pixels around it e.g. for a 4x4 image:
//!
//! ||||||
//! |yyyy|
//! |yyyy|
//! |yyyy|
//! |yyyy|
//! ||||||
//!
//! |||||||
//! |uu|vv|
//! |uu|vv|
//! |||||||
//!
//! Then each of the 2x2 pixels would match the u/v from the same quadrant
//!
//! However fancy upsampling is the default for libwebp which does a little more work to make the values smoother
//! It interpolates u and v so that for e.g. the pixel 1 down and 1 from the left the u value
//! would be (9*u0 + 3*u1 + 3*u2 + u3 + 8) / 16 and similar for the other pixels
//! The edges are mirrored, so for the pixel 1 down and 0 from the left it uses (9*u0 + 3*u2 + 3*u0 + u2 + 8) / 16

use crate::prelude::*;

/// `_mm_mulhi_epu16` emulation
#[inline(always)]
fn mulhi(v: u8, coeff: u16) -> i32 {
    ((u32::from(v) * u32::from(coeff)) >> 8) as i32
}

/// This function has been rewritten to encourage auto-vectorization.
///
/// Based on [src/dsp/yuv.h](https://github.com/webmproject/libwebp/blob/8534f53960befac04c9631e6e50d21dcb42dfeaf/src/dsp/yuv.h#L79)
/// from the libwebp source.
/// ```text
/// const YUV_FIX2: i32 = 6;
/// const YUV_MASK2: i32 = (256 << YUV_FIX2) - 1;
/// fn clip(v: i32) -> u8 {
///     if (v & !YUV_MASK2) == 0 {
///         (v >> YUV_FIX2) as u8
///     } else if v < 0 {
///         0
///     } else {
///         255
///     }
/// }
/// ```
// Clippy suggests the clamp method, but it seems to optimize worse as of rustc 1.82.0 nightly.
#[allow(clippy::manual_clamp)]
#[inline(always)]
fn clip(v: i32) -> u8 {
    const YUV_FIX2: i32 = 6;
    (v >> YUV_FIX2).max(0).min(255) as u8
}

#[inline(always)]
fn yuv_to_r(y: u8, v: u8) -> u8 {
    clip(mulhi(y, 19077) + mulhi(v, 26149) - 14234)
}

#[inline(always)]
fn yuv_to_g(y: u8, u: u8, v: u8) -> u8 {
    clip(mulhi(y, 19077) - mulhi(u, 6419) - mulhi(v, 13320) + 8708)
}

#[inline(always)]
fn yuv_to_b(y: u8, u: u8) -> u8 {
    clip(mulhi(y, 19077) + mulhi(u, 33050) - 17685)
}

/// Rows of a picture in YUV from row `first` on, which is even and can lie above the picture, with a row of chroma for two of luma.
pub(crate) struct Window<'a> {
    pub(crate) planes: [&'a [u8]; 3],
    /// Of luma, chroma has half of it.
    pub(crate) stride: usize,
    pub(crate) first: isize,
    pub(crate) width: usize,
    /// Of the whole picture.
    pub(crate) height: usize,
}

/// Converts the rows from `first` on that `out` has room for. `BPP` is 3 or 4 bytes for a pixel, of which the fourth one is opaque.
pub(crate) fn fill_rows<const BPP: usize>(out: &mut [u8], first: usize, window: &Window<'_>) {
    let [y_plane, u_plane, v_plane] = window.planes;
    let (width, chroma_width, last) = (window.width, window.width.div_ceil(2), window.height.div_ceil(2) - 1);
    let mut scratch = Vec::new();
    #[cfg(target_arch = "x86_64")]
    let has_avx2 = crate::cpu::cpu_has!("avx2");
    let line = |row: usize, first: isize| (row as isize - first) as usize;
    for (y, row) in (first..).zip(out.chunks_exact_mut(width * BPP)) {
        let luma = &y_plane[line(y, window.first) * window.stride..][..width];
        // odd rows lie nearer to the row of chroma below them, which the first and the last row do not have
        let (near, far) = (y / 2, if y % 2 == 0 { (y / 2).saturating_sub(1) } else { (y / 2 + 1).min(last) });
        let [u, v] = [u_plane, v_plane].map(|plane| {
            [near, far].map(|row| &plane[line(row, window.first / 2) * (window.stride / 2)..][..chroma_width])
        });
        #[cfg(target_arch = "x86_64")]
        if has_avx2 {
            let first = |[near, far]: [&[u8]; 2]| get_fancy_chroma_value(near[0], near[0], far[0], far[0]);
            set_pixel(&mut row[..BPP], luma[0], first(u), first(v));
            // SAFETY: AVX2 was detected on this processor.
            unsafe { super::yuv_avx2::fill_row_but_first::<BPP>(row, luma, u, v) }
            continue;
        }
        fill_row_fancy_with_2_uv_rows::<BPP>(row, luma, (u[0], u[1]), (v[0], v[1]), &mut scratch);
    }
}

/// Fills a row with the fancy interpolation as detailed
fn fill_row_fancy_with_2_uv_rows<const BPP: usize>(
    row_buffer: &mut [u8],
    y_row: &[u8],
    (u_row_1, u_row_2): (&[u8], &[u8]),
    (v_row_1, v_row_2): (&[u8], &[u8]),
    scratch: &mut Vec<u8>,
) {
    // the chroma of the whole row first, then a conversion loop without neighbours, which the compiler vectorises
    let width = y_row.len();
    scratch.resize(width * 2, 0);
    let (u_values, v_values) = scratch.split_at_mut(width);
    upsample_fancy(u_values, u_row_1, u_row_2);
    upsample_fancy(v_values, v_row_1, v_row_2);
    crate::avx2::with_avx2(|| {
        for (rgb, (&y, (&u, &v))) in row_buffer
            .chunks_exact_mut(BPP)
            .zip(y_row.iter().zip(u_values.iter().zip(v_values.iter())))
        {
            set_pixel(rgb, y, u, v);
        }
    });
}

/// One row of chroma at full width from the two nearest rows at half width: each pixel weighs its own sample 9, the
/// horizontal and the vertical neighbour 3 and the diagonal one 1; the first pixel and the last of an even width
/// have no horizontal neighbour.
fn upsample_fancy(out: &mut [u8], near: &[u8], far: &[u8]) {
    let (Some(&first_near), Some(&first_far)) = (near.first(), far.first()) else {
        return;
    };
    if let Some(first) = out.first_mut() {
        *first = get_fancy_chroma_value(first_near, first_near, first_far, first_far);
    }
    let rest = out.get_mut(1..).unwrap_or_default();
    let mut pairs = rest.chunks_exact_mut(2);
    for ((pair, n), f) in (&mut pairs).zip(near.windows(2)).zip(far.windows(2)) {
        pair[0] = get_fancy_chroma_value(n[0], n[1], f[0], f[1]);
        pair[1] = get_fancy_chroma_value(n[1], n[0], f[1], f[0]);
    }
    if let ([last], Some(&last_near), Some(&last_far)) = (pairs.into_remainder(), near.last(), far.last()) {
        *last = get_fancy_chroma_value(last_near, last_near, last_far, last_far);
    }
}

#[inline]
fn get_fancy_chroma_value(main: u8, secondary1: u8, secondary2: u8, tertiary: u8) -> u8 {
    let val0 = u16::from(main);
    let val1 = u16::from(secondary1);
    let val2 = u16::from(secondary2);
    let val3 = u16::from(tertiary);
    ((9 * val0 + 3 * val1 + 3 * val2 + val3 + 8) / 16) as u8
}

#[inline(always)]
fn set_pixel(rgb: &mut [u8], y: u8, u: u8, v: u8) {
    rgb[0] = yuv_to_r(y, v);
    rgb[1] = yuv_to_g(y, u, v);
    rgb[2] = yuv_to_b(y, u);
    if let Some(alpha) = rgb.get_mut(3) {
        *alpha = 255;
    }
}

// constants used for yuv -> rgb conversion, using ones from libwebp
const YUV_FIX: i32 = 16;
const YUV_HALF: i32 = 1 << (YUV_FIX - 1);

/// converts the whole image to yuv data and pads it to whole macroblocks by repeating the last column and row (the original
/// version of this function dropped odd trailing rows and columns and padded with zeros; changed for imagia)
pub(crate) fn convert_image_yuv<const BPP: usize>(
    image_data: &[u8],
    width: u16,
    height: u16,
) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let width = usize::from(width);
    let height = usize::from(height);
    let mb_width = width.div_ceil(16);
    let mb_height = height.div_ceil(16);
    let luma_width = 16 * mb_width;
    let chroma_width = 8 * mb_width;
    let mut y_bytes = vec![0u8; luma_width * 16 * mb_height];
    let mut u_bytes = vec![0u8; chroma_width * 8 * mb_height];
    let mut v_bytes = vec![0u8; chroma_width * 8 * mb_height];
    let pixel = |x: usize, y: usize| &image_data[(y.min(height - 1) * width + x.min(width - 1)) * BPP..][..BPP];

    for y in 0..16 * mb_height {
        for x in 0..luma_width {
            y_bytes[y * luma_width + x] = rgb_to_y(pixel(x, y));
        }
    }
    for y in 0..8 * mb_height {
        for x in 0..chroma_width {
            let (p1, p2, p3, p4) = (pixel(2 * x, 2 * y), pixel(2 * x + 1, 2 * y), pixel(2 * x, 2 * y + 1), pixel(2 * x + 1, 2 * y + 1));
            u_bytes[y * chroma_width + x] = rgb_to_u_avg(p1, p2, p3, p4);
            v_bytes[y * chroma_width + x] = rgb_to_v_avg(p1, p2, p3, p4);
        }
    }
    (y_bytes, u_bytes, v_bytes)
}

pub(crate) fn convert_image_y<const BPP: usize>(
    image_data: &[u8],
    width: u16,
    height: u16,
) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let width = usize::from(width);
    let height = usize::from(height);
    let mb_width = width.div_ceil(16);
    let mb_height = height.div_ceil(16);
    let luma_width = 16 * mb_width;
    let chroma_size = 8 * mb_width * 8 * mb_height;
    let mut y_bytes = vec![0u8; luma_width * 16 * mb_height];
    for y in 0..16 * mb_height {
        for x in 0..luma_width {
            let v = image_data[(y.min(height - 1) * width + x.min(width - 1)) * BPP];
            y_bytes[y * luma_width + x] = rgb_to_y(&[v, v, v]);
        }
    }
    (y_bytes, vec![128u8; chroma_size], vec![128u8; chroma_size])
}

// values come from libwebp
// Y = 0.2568 * R + 0.5041 * G + 0.0979 * B + 16
// U = -0.1482 * R - 0.2910 * G + 0.4392 * B + 128
// V = 0.4392 * R - 0.3678 * G - 0.0714 * B + 128

// this is converted to 16 bit fixed point by multiplying by 2^16
// and shifting back

fn rgb_to_y(rgb: &[u8]) -> u8 {
    let luma = 16839 * i32::from(rgb[0]) + 33059 * i32::from(rgb[1]) + 6420 * i32::from(rgb[2]);
    ((luma + YUV_HALF + (16 << YUV_FIX)) >> YUV_FIX) as u8
}

// get the average of the four surrounding pixels
fn rgb_to_u_avg(rgb1: &[u8], rgb2: &[u8], rgb3: &[u8], rgb4: &[u8]) -> u8 {
    let u1 = rgb_to_u_raw(rgb1);
    let u2 = rgb_to_u_raw(rgb2);
    let u3 = rgb_to_u_raw(rgb3);
    let u4 = rgb_to_u_raw(rgb4);

    ((u1 + u2 + u3 + u4) >> (YUV_FIX + 2)) as u8
}

// get the average of the four surrounding pixels
fn rgb_to_v_avg(rgb1: &[u8], rgb2: &[u8], rgb3: &[u8], rgb4: &[u8]) -> u8 {
    let v1 = rgb_to_v_raw(rgb1);
    let v2 = rgb_to_v_raw(rgb2);
    let v3 = rgb_to_v_raw(rgb3);
    let v4 = rgb_to_v_raw(rgb4);

    ((v1 + v2 + v3 + v4) >> (YUV_FIX + 2)) as u8
}

fn rgb_to_u_raw(rgb: &[u8]) -> i32 {
    -9719 * i32::from(rgb[0]) - 19081 * i32::from(rgb[1]) + 28800 * i32::from(rgb[2]) + (128 << YUV_FIX)
}

fn rgb_to_v_raw(rgb: &[u8]) -> i32 {
    28800 * i32::from(rgb[0]) - 24116 * i32::from(rgb[1]) - 4684 * i32::from(rgb[2]) + (128 << YUV_FIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fancy_grid() {
        #[rustfmt::skip]
        let y_buffer = [
            77, 162, 202, 185,
            28, 13, 199, 182,
            135, 147, 164, 135, 
            66, 27, 171, 130,
        ];

        #[rustfmt::skip]
        let u_buffer = [
            34, 101, 
            123, 163
        ];

        #[rustfmt::skip]
        let v_buffer = [
            97, 167,
            149, 23,
        ];

        let mut rgb_buffer = [0u8; 16 * 3];
        let window = Window {
            planes: [&y_buffer, &u_buffer, &v_buffer],
            stride: 4,
            first: 0,
            width: 4,
            height: 4,
        };
        fill_rows::<3>(&mut rgb_buffer, 0, &window);

        #[rustfmt::skip]
        let upsampled_u_buffer = [
            34, 51, 84, 101,
            56, 71, 101, 117,
            101, 112, 136, 148,
            123, 133, 153, 163,
        ];

        #[rustfmt::skip]
        let upsampled_v_buffer = [
            97, 115, 150, 167,
            110, 115, 126, 131,
            136, 117, 78, 59,
            149, 118, 55, 23,
        ];

        let mut upsampled_rgb_buffer = [0u8; 16 * 3];
        for (((rgb_val, y), u), v) in upsampled_rgb_buffer
            .chunks_exact_mut(3)
            .zip(y_buffer)
            .zip(upsampled_u_buffer)
            .zip(upsampled_v_buffer)
        {
            rgb_val[0] = yuv_to_r(y, v);
            rgb_val[1] = yuv_to_g(y, u, v);
            rgb_val[2] = yuv_to_b(y, u);
        }

        assert_eq!(rgb_buffer, upsampled_rgb_buffer);
    }

    #[test]
    fn every_size_is_converted_as_the_formula_says() {
        let noise = |len: usize, seed: usize| -> Vec<u8> { (0..len).map(|i| ((i + seed) * (i + 7) * 2_654_435_761 >> 13) as u8).collect() };
        for (width, height) in [(1_usize, 1_usize), (2, 2), (3, 5), (32, 3), (33, 4), (34, 7), (64, 2), (65, 2), (66, 6), (97, 3), (131, 8)] {
            let stride = width.next_multiple_of(16);
            let (rows, chroma_rows) = (height.next_multiple_of(16), height.next_multiple_of(16) / 2);
            let (y, u, v) = (noise(stride * rows, 1), noise(stride / 2 * chroma_rows, 2), noise(stride / 2 * chroma_rows, 3));
            let mut expected = vec![255; width * height * 4];
            let (last_x, last_y) = (width.div_ceil(2) - 1, height.div_ceil(2) - 1);
            for (i, pixel) in expected.chunks_mut(4).enumerate() {
                let (px, py) = (i % width, i / width);
                let beside = |p: usize, last: usize| if p % 2 == 0 { (p / 2).saturating_sub(1) } else { (p / 2 + 1).min(last) };
                let (cx, cy, nx, ny) = (px / 2, py / 2, beside(px, last_x), beside(py, last_y));
                let chroma = |plane: &[u8]| {
                    let at = |x: usize, y: usize| plane[y * stride / 2 + x];
                    get_fancy_chroma_value(at(cx, cy), at(nx, cy), at(cx, ny), at(nx, ny))
                };
                set_pixel(pixel, y[py * stride + px], chroma(&u), chroma(&v));
            }
            let window = Window {
                planes: [&y, &u, &v],
                stride,
                first: 0,
                width,
                height,
            };
            let mut rgba = vec![0; expected.len()];
            fill_rows::<4>(&mut rgba, 0, &window);
            assert!(rgba == expected, "{width}x{height}");
            let mut rgb = vec![0; width * height * 3];
            fill_rows::<3>(&mut rgb, 0, &window);
            let without_alpha: Vec<u8> = expected.chunks(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
            assert!(rgb == without_alpha, "{width}x{height}");
        }
    }

    #[test]
    fn test_yuv_conversions() {
        let (y, u, v) = (203, 40, 42);

        assert_eq!(yuv_to_r(y, v), 80);
        assert_eq!(yuv_to_g(y, u, v), 255);
        assert_eq!(yuv_to_b(y, u), 40);
    }
}
