//! A whole picture out of the rows that could be read, still in the file's own layout.

use super::{RawColor, RawPng, passes};
use crate::{FillMode, prelude::*};

const GRAY: u8 = 128;
const OPAQUE: u8 = 255;

/// Rows of pixels that take `bits` each, the first one in the high bits of a byte.
struct Canvas {
    rows: Vec<u8>,
    stride: usize,
    bits: usize,
}

/// The largest pixel has four samples of 16 bits.
type Pixel = [u8; 8];

fn get(rows: &[u8], start: usize, x: usize, bits: usize) -> Pixel {
    let mut pixel = Pixel::default();
    if bits < 8 {
        let shift = 8 - bits - x * bits % 8;
        pixel[0] = rows[start + x * bits / 8] >> shift & ((1 << bits) - 1);
    } else {
        let bytes = bits / 8;
        pixel[..bytes].copy_from_slice(&rows[start + x * bytes..][..bytes]);
    }
    pixel
}

impl Canvas {
    fn get(&self, x: usize, y: usize) -> Pixel {
        get(&self.rows, y * self.stride, x, self.bits)
    }

    fn put(&mut self, x: usize, y: usize, pixel: Pixel) {
        let start = y * self.stride;
        if self.bits < 8 {
            let shift = 8 - self.bits - x * self.bits % 8;
            let byte = &mut self.rows[start + x * self.bits / 8];
            let mask = ((1 << self.bits) - 1) << shift;
            *byte = *byte & !mask | pixel[0] << shift;
        } else {
            let bytes = self.bits / 8;
            self.rows[start + x * bytes..][..bytes].copy_from_slice(&pixel[..bytes]);
        }
    }
}

impl RawPng {
    /// How many rows from the top show something that was read. The first pass of an interlaced picture stands for eight
    /// rows each.
    pub fn readable_rows(&self) -> u32 {
        if !self.interlaced {
            return self.rows_recovered.min(self.height);
        }
        let plan = passes(true, self.width as usize, self.height as usize);
        let first = plan
            .first()
            .map_or(0, |pass| (pass.height as u32).min(self.rows_recovered));
        first.saturating_mul(8).min(self.height)
    }

    /// The same picture with all rows in the order of the picture, so that [`RawPng::encode`] can write all of it. What a cut
    /// interlaced file lacks of its rows is as coarse as the passes that are there, rows without anything are filled.
    pub fn completed(&self, fill: FillMode) -> Self {
        let valid = self.readable_rows() as usize;
        self.completed_where(fill, |row| row < valid)
    }

    /// [`RawPng::completed`] where rows can be missing anywhere.
    pub(crate) fn completed_where(&self, fill: FillMode, is_there: impl Fn(usize) -> bool) -> Self {
        let (width, height) = (self.width as usize, self.height as usize);
        let bits = self.bits_per_pixel();
        let stride = self.row_bytes();
        let mut canvas = Canvas {
            rows: vec![0; stride * height],
            stride,
            bits,
        };
        if self.interlaced {
            self.join_passes(&mut canvas);
        } else {
            let known = self.rows.len().min(canvas.rows.len());
            canvas.rows[..known].copy_from_slice(&self.rows[..known]);
        }
        let pixel = self.fill_pixel(fill);
        for y in (0..height).filter(|&y| !is_there(y)) {
            if fill == FillMode::PreviousRow && y > 0 {
                canvas.rows.copy_within((y - 1) * stride..y * stride, y * stride);
            } else {
                canvas.rows[y * stride..][..stride].fill(0);
                for x in 0..width {
                    canvas.put(x, y, pixel);
                }
            }
        }
        Self {
            interlaced: false,
            chunks: self.chunks.clone(),
            chunks_behind: self.chunks_behind.clone(),
            rows: canvas.rows,
            rows_recovered: self.height,
            stopped_by: None,
            ..*self
        }
    }

    fn join_passes(&self, canvas: &mut Canvas) {
        let mut start = 0;
        let mut left = self.rows_recovered as usize;
        for pass in passes(true, self.width as usize, self.height as usize) {
            let stride = (pass.width * canvas.bits).div_ceil(8);
            for j in 0..pass.height {
                let y = pass.y0 + j * pass.dy;
                for i in 0..pass.width {
                    let x = pass.x0 + i * pass.dx;
                    let pixel = if j < left {
                        get(&self.rows, start + j * stride, i, canvas.bits)
                    } else {
                        canvas.get(x - pass.x0, y - pass.y0)
                    };
                    canvas.put(x, y, pixel);
                }
            }
            start += pass.height * stride;
            left = left.saturating_sub(pass.height);
        }
    }

    fn chunk(&self, kind: [u8; 4]) -> Option<&[u8]> {
        let chunk = self.chunks.iter().find(|chunk| chunk.kind == kind);
        chunk.map(|chunk| chunk.data.as_slice())
    }

    /// The pixel of the file's own layout that is nearest to what the mode asks for.
    fn fill_pixel(&self, fill: FillMode) -> Pixel {
        let is_empty = matches!(fill, FillMode::Zeros | FillMode::Transparent);
        let transparency = self.chunk(*b"tRNS");
        let mut pixel = Pixel::default();
        match self.color {
            RawColor::Indexed => {
                let palette = self.chunk(*b"PLTE").unwrap_or_default();
                pixel[0] = nearest_entry(palette, transparency.unwrap_or_default(), self.bit_depth, is_empty);
            }
            RawColor::Gray | RawColor::Rgb if is_empty => {
                // the colour that stands for transparent has two bytes for every sample
                let bytes = usize::from(self.bit_depth).div_ceil(8);
                let samples = transparency.unwrap_or_default().as_chunks::<2>().0;
                for (to, sample) in pixel.chunks_mut(bytes).zip(samples.iter().take(self.color.samples())) {
                    to.copy_from_slice(&sample[2 - bytes..]);
                }
            }
            _ if is_empty => {}
            color => {
                let has_alpha = matches!(color, RawColor::GrayAlpha | RawColor::Rgba);
                let samples = color.samples();
                let bytes = usize::from(self.bit_depth).div_ceil(8);
                for (number, to) in pixel.chunks_mut(bytes).take(samples).enumerate() {
                    if has_alpha && number + 1 == samples {
                        to.fill(OPAQUE);
                    } else {
                        to[0] = GRAY >> (8 - self.bit_depth.min(8));
                    }
                }
            }
        }
        pixel
    }
}

fn nearest_entry(palette: &[u8], alphas: &[u8], depth: u8, is_empty: bool) -> u8 {
    const WEIGHT_OF_ALPHA: u32 = 4;
    let (level, alpha) = if is_empty { (0, 0) } else { (GRAY, OPAQUE) };
    let entries = palette.as_chunks::<3>().0.iter().take(1 << depth);
    let distance = |(number, color): (usize, &[u8; 3])| {
        let own = alphas.get(number).copied().unwrap_or(OPAQUE);
        let colors: u32 = color.iter().map(|&sample| u32::from(sample.abs_diff(level))).sum();
        colors + u32::from(own.abs_diff(alpha)) * WEIGHT_OF_ALPHA
    };
    let nearest = entries.enumerate().min_by_key(|&entry| distance(entry));
    nearest.map_or(0, |(number, _)| number as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(bit_depth: u8, color: RawColor) -> (RawPng, Vec<u8>) {
        const SIDE: (u32, u32) = (21, 13);
        let mut raw = RawPng {
            width: SIDE.0,
            height: SIDE.1,
            bit_depth,
            color,
            interlaced: true,
            chunks: Vec::new(),
            chunks_behind: Vec::new(),
            rows: Vec::new(),
            rows_recovered: 0,
            stopped_by: None,
        };
        let bits = raw.bits_per_pixel();
        let pixel = |x: usize, y: usize| {
            let mut pixel = Pixel::default();
            for (at, byte) in pixel.iter_mut().take(bits.div_ceil(8)).enumerate() {
                *byte = (x * 31 + y * 17 + at * 7) as u8 & (((1_u32 << bits.min(8)) - 1) as u8);
            }
            pixel
        };
        let canvas_of = |width: usize, height: usize| {
            let stride = (width * bits).div_ceil(8);
            Canvas {
                rows: vec![0; stride * height],
                stride,
                bits,
            }
        };
        let mut whole = canvas_of(raw.width as usize, raw.height as usize);
        for pass in passes(true, raw.width as usize, raw.height as usize) {
            let mut part = canvas_of(pass.width, pass.height);
            for (i, j) in (0..pass.height).flat_map(|j| (0..pass.width).map(move |i| (i, j))) {
                let (x, y) = (pass.x0 + i * pass.dx, pass.y0 + j * pass.dy);
                part.put(i, j, pixel(x, y));
                whole.put(x, y, pixel(x, y));
            }
            raw.rows.extend_from_slice(&part.rows);
            raw.rows_recovered += pass.height as u32;
        }
        (raw, whole.rows)
    }

    #[test]
    fn passes_become_the_picture() {
        let kinds = [
            (1, RawColor::Gray),
            (2, RawColor::Indexed),
            (4, RawColor::Indexed),
            (8, RawColor::Rgb),
            (16, RawColor::Rgba),
        ];
        for (depth, color) in kinds {
            let (raw, whole) = picture(depth, color);
            let completed = raw.completed(FillMode::Gray);
            assert!(!completed.interlaced);
            assert_eq!(completed.rows, whole, "{depth} {color:?}");
        }
    }

    #[test]
    fn a_missing_row_has_the_nearest_entry_of_the_palette() {
        let palette = [250, 250, 250, 0, 0, 0, 120, 130, 125, 10, 0, 0];
        assert_eq!(nearest_entry(&palette, &[], 2, false), 2);
        assert_eq!(nearest_entry(&palette, &[], 2, true), 1);
        // a transparent entry stands for nothing
        assert_eq!(nearest_entry(&palette, &[0], 2, true), 0);
        assert_eq!(nearest_entry(&palette, &[255, 255, 0], 2, false), 0);
    }
}
