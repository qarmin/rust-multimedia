//! Pictures for the encoders made from RGB.

use crate::encoders::common::{BT601, Frame};

const NEUTRAL: u8 = 128;
const FRACTION_BITS: u32 = 16;
const ROUNDING: i32 = 1 << (FRACTION_BITS - 1);

fn fixed(value: f64) -> i32 {
    (value * f64::from(1 << FRACTION_BITS)).round() as i32
}

impl Frame {
    /// BT.601 limited range, the matrix every decoder assumes for pictures of standard size; `rgb` has three bytes per pixel.
    pub fn from_rgb(width: u32, height: u32, rgb: &[u8]) -> Self {
        let (columns, rows) = (width as usize, height as usize);
        let (chroma_width, chroma_height) = Self::chroma_size(width, height);
        let pixel = |x: usize, y: usize| -> [i32; 3] {
            let start = (y.min(rows - 1) * columns + x.min(columns - 1)) * 3;
            let sample = rgb.get(start..start + 3).unwrap_or(&[0; 3]);
            [i32::from(sample[0]), i32::from(sample[1]), i32::from(sample[2])]
        };
        let (luma_red, luma_green, luma_blue) = (
            fixed(0.299 * 219.0 / 255.0),
            fixed(0.587 * 219.0 / 255.0),
            fixed(0.114 * 219.0 / 255.0),
        );
        let (u_scale, v_scale) = (fixed(224.0 / 255.0 / 1.772), fixed(224.0 / 255.0 / 1.402));
        let mut luma = Vec::with_capacity(columns * rows);
        for y in 0..rows {
            for x in 0..columns {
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
                    let sample = pixel(cx * 2 + dx, cy * 2 + dy);
                    sum.iter_mut().zip(sample).for_each(|(total, value)| *total += value);
                }
                let [red, green, blue] = sum.map(|total| (total + 2) / 4);
                let luma =
                    (red * fixed(0.299) + green * fixed(0.587) + blue * fixed(0.114) + ROUNDING) >> FRACTION_BITS;
                let u = (((blue - luma) * u_scale + ROUNDING) >> FRACTION_BITS) + i32::from(NEUTRAL);
                let v = (((red - luma) * v_scale + ROUNDING) >> FRACTION_BITS) + i32::from(NEUTRAL);
                chroma_u.push(u.clamp(0, 255) as u8);
                chroma_v.push(v.clamp(0, 255) as u8);
            }
        }
        Self {
            width,
            height,
            planes: [luma, chroma_u, chroma_v],
            full_range: false,
            color_codes: BT601,
            alpha: None,
        }
    }
}
