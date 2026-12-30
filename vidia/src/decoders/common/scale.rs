//! Small RGB pictures straight from the planes of a frame, without the large one in between.

use crate::decoders::common::{
    colors::ColorChange,
    media::{Frame, Matrix, Orientation, PixelAspect, Plane},
    rgb::{RgbImage, fitted_size},
};

/// Above this height video without colour information is taken for HD and thus BT.709.
const MAX_SD_HEIGHT: u32 = 576;
const MID_GREY: f32 = 128.0;
/// Scaled samples are like those of 8 bits.
const SCALED_DEPTH: u8 = 8;
const SCALED_RANGE: f32 = 256.0;

/// Which samples of a line make up those of a line of another length.
struct Taps {
    /// First sample and how many weights belong to each new one.
    spans: Vec<(usize, usize)>,
    weights: Vec<f32>,
}

impl Taps {
    /// Means of the covered part when the line gets shorter, else between the two nearest samples.
    fn new(old: usize, new: usize) -> Self {
        let mut taps = Self {
            spans: Vec::with_capacity(new),
            weights: Vec::new(),
        };
        let ratio = old as f64 / new as f64;
        for place in 0..new {
            let start = taps.weights.len();
            let first = if new < old {
                let (from, to) = (place as f64 * ratio, ((place + 1) as f64 * ratio).min(old as f64));
                let first = from as usize;
                let covered = (first..old)
                    .map(|sample| (to.min((sample + 1) as f64) - from.max(sample as f64)) / ratio)
                    .take_while(|&share| share > 0.0);
                taps.weights.extend(covered.map(|share| share as f32));
                first
            } else {
                let centre = ((place as f64 + 0.5) * ratio - 0.5).clamp(0.0, (old - 1) as f64);
                let first = (centre as usize).min(old.saturating_sub(2));
                let second = (centre - first as f64) as f32;
                taps.weights.push(1.0 - second);
                if old > 1 {
                    taps.weights.push(second);
                }
                first
            };
            taps.spans.push((first, taps.weights.len() - start));
        }
        taps
    }

    fn iter(&self) -> impl Iterator<Item = (usize, &[f32])> {
        let mut rest = self.weights.as_slice();
        self.spans.iter().map(move |&(first, count)| {
            let (weights, behind) = rest.split_at(count);
            rest = behind;
            (first, weights)
        })
    }
}

trait Sample: Copy {
    fn number(self) -> f32;
}

impl Sample for u8 {
    fn number(self) -> f32 {
        f32::from(self)
    }
}

impl Sample for u16 {
    fn number(self) -> f32 {
        f32::from(self)
    }
}

fn scaled<S: Sample>(
    samples: &[S],
    (width, height): (usize, usize),
    (new_width, new_height): (usize, usize),
) -> Vec<f32> {
    let (columns, rows) = (Taps::new(width, new_width), Taps::new(height, new_height));
    let mut scaled = Vec::with_capacity(new_width * new_height);
    let mut line = vec![0.0_f32; width];
    for (first, weights) in rows.iter() {
        line.fill(0.0);
        for (row, &weight) in samples.chunks_exact(width).skip(first).zip(weights) {
            for (sum, &sample) in line.iter_mut().zip(row) {
                *sum += sample.number() * weight;
            }
        }
        scaled.extend(columns.iter().map(|(first, weights)| {
            let covered = line.get(first..).unwrap_or_default();
            covered
                .iter()
                .zip(weights)
                .map(|(sample, weight)| sample * weight)
                .sum::<f32>()
        }));
    }
    // a plane that is too short is grey where it ends
    scaled.resize(new_width * new_height, MID_GREY);
    scaled
}

/// The plane in its new size with samples from 0 to 255, grey when it is missing.
fn scaled_plane(plane: &Plane, bit_depth: u8, old: (u32, u32), new: (usize, usize)) -> Vec<f32> {
    let old = (old.0 as usize, old.1 as usize);
    if old.0 == 0 || old.1 == 0 {
        return vec![MID_GREY; new.0 * new.1];
    }
    match plane {
        Plane::U8(samples) => scaled(samples, old, new),
        Plane::U16(samples) => {
            let unit = f32::from(1_u16 << bit_depth.saturating_sub(8).min(8));
            let mut values = scaled(samples, old, new);
            for value in &mut values {
                *value /= unit;
            }
            values
        }
    }
}

/// Factors of the conversion for samples from 0 to 255.
struct Factors {
    black: f32,
    luma: f32,
    red_v: f32,
    green_u: f32,
    green_v: f32,
    blue_u: f32,
}

impl Factors {
    fn new(matrix: Matrix, full_range: bool) -> Self {
        let (red, blue) = matrix.luma_shares();
        let (red, blue) = (red as f32, blue as f32);
        let green = 1.0 - red - blue;
        let (black, luma, chroma) = if full_range {
            (0.0, 1.0, 1.0)
        } else {
            (16.0, 255.0 / 219.0, 255.0 / 224.0)
        };
        Self {
            black,
            luma,
            red_v: 2.0 * (1.0 - red) * chroma,
            green_u: 2.0 * blue * (1.0 - blue) / green * chroma,
            green_v: 2.0 * red * (1.0 - red) / green * chroma,
            blue_u: 2.0 * (1.0 - blue) * chroma,
        }
    }

    fn convert(&self, y: f32, u: f32, v: f32) -> [f32; 3] {
        let y = (y - self.black) * self.luma;
        let (u, v) = (u - MID_GREY, v - MID_GREY);
        [
            y + self.red_v * v,
            y - self.green_u * u - self.green_v * v,
            y + self.blue_u * u,
        ]
    }
}

impl Frame {
    /// The matrix of the frame, or the usual one for its size when it does not tell.
    pub fn assumed_matrix(&self) -> Matrix {
        match self.color.matrix {
            Matrix::Unspecified if self.height > MAX_SD_HEIGHT => Matrix::Bt709,
            matrix => matrix,
        }
    }

    /// The picture turned upright, with square pixels and scaled down to fit into the given size. Much faster than
    /// [`to_rgb`](Self::to_rgb) and scaling, the smaller the more so.
    pub fn to_rgb_fitted(
        &self,
        orientation: Orientation,
        aspect: PixelAspect,
        max_width: u32,
        max_height: u32,
    ) -> Result<imagia::Image, imagia::Error> {
        self.to_rgb_fitted_buffer(orientation, aspect, max_width, max_height)
            .try_into()
    }

    /// The same as a plain buffer.
    pub fn to_rgb_fitted_buffer(
        &self,
        orientation: Orientation,
        aspect: PixelAspect,
        max_width: u32,
        max_height: u32,
    ) -> RgbImage {
        let (max_width, max_height) = orientation.size_of((max_width, max_height));
        let shown = aspect.shown_size((self.width, self.height));
        let (width, height) = fitted_size(shown, (max_width, max_height));
        if (width, height) == (self.width, self.height) || self.width == 0 || self.height == 0 {
            return self.to_rgb_buffer().turned(orientation);
        }
        let new = (width as usize, height as usize);
        let chroma_size = self.chroma.plane_size(self.width, self.height);
        let [luma, chroma_u, chroma_v] = &self.planes;
        let luma = scaled_plane(luma, self.bit_depth, (self.width, self.height), new);
        let chroma = [chroma_u, chroma_v].map(|plane| scaled_plane(plane, self.bit_depth, chroma_size, new));
        let matrix = self.assumed_matrix();
        if let Some(change) = ColorChange::for_screen(self.color, SCALED_DEPTH) {
            let mut pixels = Vec::with_capacity(new.0 * new.1 * 3);
            let [chroma_u, chroma_v] = &chroma;
            let lines = luma
                .chunks(new.0)
                .zip(chroma_u.chunks(new.0))
                .zip(chroma_v.chunks(new.0));
            for ((luma, chroma_u), chroma_v) in lines {
                let line =
                    [luma, chroma_u, chroma_v].map(|line| line.iter().map(|sample| sample / SCALED_RANGE).collect());
                change.line_to_rgb(line, &mut pixels);
            }
            return RgbImage { width, height, pixels }.turned(orientation);
        }
        let factors = Factors::new(matrix, self.color.full_range);
        let mut pixels = Vec::with_capacity(new.0 * new.1 * 3);
        for ((&y, &u), &v) in luma.iter().zip(&chroma[0]).zip(&chroma[1]) {
            let pixel = if matrix == Matrix::Identity {
                [v, y, u]
            } else {
                factors.convert(y, u, v)
            };
            pixels.extend(pixel.map(|value| (value + 0.5) as u8));
        }
        RgbImage { width, height, pixels }.turned(orientation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::common::media::{Chroma, ColorInfo, Rotation};

    const WIDTH: u32 = 97;
    const HEIGHT: u32 = 61;

    /// Slopes in all planes, which every way to scale them down has to keep.
    fn frame(chroma: Chroma, bit_depth: u8) -> Frame {
        let plane = |(width, height): (u32, u32), across: u32, down: u32| {
            let places = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
            let values = places.map(|(x, y)| 40 + across * x / width.max(1) + down * y / height.max(1));
            if bit_depth == 8 {
                Plane::U8(values.map(|value| value as u8).collect())
            } else {
                Plane::U16(values.map(|value| (value as u16) << (bit_depth - 8)).collect())
            }
        };
        let chroma_size = chroma.plane_size(WIDTH, HEIGHT);
        Frame {
            width: WIDTH,
            height: HEIGHT,
            chroma,
            bit_depth,
            color: ColorInfo::default(),
            pixel_aspect: None,
            pts: None,
            damaged: false,
            lost_blocks: None,
            planes: [
                plane((WIDTH, HEIGHT), 100, 60),
                plane(chroma_size, 90, 40),
                plane(chroma_size, 20, 120),
            ],
            alpha: None,
        }
    }

    #[test]
    fn the_same_as_scaling_the_large_picture() {
        // the slopes are steep, and with odd sizes the chroma samples reach over the edge
        const TOLERANCE: u8 = 8;
        for (chroma, bit_depth) in [
            (Chroma::Yuv420, 8),
            (Chroma::Yuv422, 10),
            (Chroma::Yuv444, 12),
            (Chroma::Monochrome, 8),
        ] {
            let frame = frame(chroma, bit_depth);
            for orientation in [
                Orientation::UPRIGHT,
                Orientation::turned(Rotation::Clockwise90),
                Orientation::mirrored(Rotation::Half),
            ] {
                for aspect in [PixelAspect::SQUARE, PixelAspect::new(3, 2).unwrap()] {
                    let expected = frame.to_rgb_buffer().turned(orientation);
                    let expected = expected.fitted_with_aspect(aspect.turned(orientation), 40, 30);
                    let got = frame.to_rgb_fitted_buffer(orientation, aspect, 40, 30);
                    assert!(got.width.abs_diff(expected.width) <= 1 && got.height.abs_diff(expected.height) <= 1);
                    if (got.width, got.height) == (expected.width, expected.height) {
                        let pairs = got.pixels.iter().zip(&expected.pixels);
                        let worst = pairs.map(|(a, b)| a.abs_diff(*b)).max().unwrap();
                        assert!(worst <= TOLERANCE, "{worst} with {chroma:?} {orientation:?} {aspect:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn high_dynamic_range_looks_like_the_usual_one() {
        const PQ: u8 = 16;
        let mut frame = frame(Chroma::Yuv420, 10);
        frame.planes = [
            // 100 candelas
            Plane::U16(vec![509; (WIDTH * HEIGHT) as usize]),
            Plane::U16(vec![512; (WIDTH * HEIGHT) as usize]),
            Plane::U16(vec![512; (WIDTH * HEIGHT) as usize]),
        ];
        let pale = frame.to_rgb_buffer().pixels[0];
        frame.color.transfer = PQ;
        let large = frame.to_rgb_buffer().pixels;
        let small = frame
            .to_rgb_fitted_buffer(Orientation::UPRIGHT, PixelAspect::SQUARE, 40, 30)
            .pixels;
        let grey = large[0];
        assert!(grey > pale + 40, "{grey} {pale}");
        assert!(
            large.iter().chain(&small).all(|&value| value.abs_diff(grey) <= 1),
            "{grey} {small:?}"
        );
    }

    #[test]
    fn odd_sizes() {
        let wide = PixelAspect::new(4, 1).unwrap();
        let mut frame = frame(Chroma::Yuv420, 8);
        let large = frame.to_rgb_fitted_buffer(Orientation::UPRIGHT, wide, u32::MAX, u32::MAX);
        assert_eq!((large.width, large.height), (WIDTH * 4, HEIGHT));
        assert_eq!(large.pixels.len(), (WIDTH * 4 * HEIGHT * 3) as usize);
        assert_eq!(
            frame
                .to_rgb_fitted_buffer(Orientation::UPRIGHT, PixelAspect::SQUARE, 1, 1)
                .pixels
                .len(),
            3
        );
        frame.planes[0] = Plane::U8(vec![0; 10]);
        assert_eq!(
            frame
                .to_rgb_fitted_buffer(Orientation::UPRIGHT, PixelAspect::SQUARE, 9, 9)
                .height,
            5
        );
    }
}
