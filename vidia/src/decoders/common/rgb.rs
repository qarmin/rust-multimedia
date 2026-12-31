//! Conversion of decoded pictures to 8 bit RGB.

use crate::decoders::common::{
    colors::ColorChange,
    media::{Frame, Matrix, Orientation, PixelAspect, Plane},
};

const FRACTION_BITS: u32 = 14;
const ROUNDING: i32 = 1 << (FRACTION_BITS - 1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbImage {
    pub width: u32,
    pub height: u32,
    /// Three bytes for each pixel, without padding between rows.
    pub pixels: Vec<u8>,
}

impl TryFrom<RgbImage> for imagia::Image {
    type Error = imagia::Error;

    fn try_from(image: RgbImage) -> Result<Self, Self::Error> {
        Self::from_u8(image.width, image.height, imagia::ColorType::Rgb, image.pixels)
    }
}

/// The largest size of this shape that fits, but no more than it is.
pub(crate) fn fitted_size((width, height): (u32, u32), (max_width, max_height): (u32, u32)) -> (u32, u32) {
    if width <= max_width.max(1) && height <= max_height.max(1) {
        return (width, height);
    }
    let (width, height) = (u64::from(width), u64::from(height));
    let (max_width, max_height) = (u64::from(max_width.max(1)), u64::from(max_height.max(1)));
    let (width, height) = if width * max_height > height * max_width {
        (max_width, (height * max_width / width).max(1))
    } else {
        ((width * max_height / height).max(1), max_height)
    };
    (width as u32, height as u32)
}

impl RgbImage {
    /// The picture as a player shows it.
    #[must_use]
    pub fn turned(self, orientation: Orientation) -> Self {
        if orientation.is_upright() {
            return self;
        }
        let size = (self.width as usize, self.height as usize);
        let (new_width, new_height) = orientation.size_of(size);
        let mut pixels = Vec::with_capacity(self.pixels.len());
        for row in 0..new_height {
            for column in 0..new_width {
                let (x, y) = orientation.source_of((column, row), size);
                let start = (y * size.0 + x) * 3;
                pixels.extend_from_slice(self.pixels.get(start..start + 3).unwrap_or_default());
            }
        }
        Self {
            width: new_width as u32,
            height: new_height as u32,
            pixels,
        }
    }

    /// Scaled down with its aspect ratio kept until it fits, by averaging; smaller pictures stay as they are.
    #[must_use]
    pub fn fitted(self, max_width: u32, max_height: u32) -> Self {
        let (width, height) = fitted_size((self.width, self.height), (max_width, max_height));
        self.shrunk(width, height)
    }

    /// Like [`fitted`](Self::fitted) for samples of this shape. The result has square ones.
    pub fn fitted_with_aspect(self, aspect: PixelAspect, max_width: u32, max_height: u32) -> Self {
        let shown = aspect.shown_size((self.width, self.height));
        let (width, height) = fitted_size(shown, (max_width, max_height));
        let (own_width, own_height) = (self.width, self.height);
        self.shrunk(width.min(own_width), height.min(own_height))
            .enlarged(width, height)
    }

    /// Every new pixel is the mean of those it covers.
    fn shrunk(self, new_width: u32, new_height: u32) -> Self {
        if (new_width, new_height) == (self.width, self.height) {
            return self;
        }
        let (width, height) = (u64::from(self.width), u64::from(self.height));
        let (new_width, new_height) = (u64::from(new_width), u64::from(new_height));
        let mut pixels = Vec::with_capacity((new_width * new_height * 3) as usize);
        for row in 0..new_height {
            let rows = row * height / new_height..((row + 1) * height).div_ceil(new_height);
            for column in 0..new_width {
                let columns = column * width / new_width..((column + 1) * width).div_ceil(new_width);
                let mut sums = [0_u64; 3];
                for y in rows.clone() {
                    let line = ((y * width + columns.start) * 3) as usize..((y * width + columns.end) * 3) as usize;
                    for pixel in self.pixels.get(line).unwrap_or_default().as_chunks::<3>().0 {
                        for (sum, &sample) in sums.iter_mut().zip(pixel) {
                            *sum += u64::from(sample);
                        }
                    }
                }
                let area = (rows.end - rows.start) * (columns.end - columns.start);
                pixels.extend(sums.map(|sum| ((sum + area / 2) / area) as u8));
            }
        }
        Self {
            width: new_width as u32,
            height: new_height as u32,
            pixels,
        }
    }

    /// New pixels are between their two neighbours in both directions.
    fn enlarged(self, width: u32, height: u32) -> Self {
        if (width, height) == (self.width, self.height) {
            return self;
        }
        const ONE: u64 = 256;
        let neighbours = |at: u32, new: u32, old: u32| {
            let centre = (2 * u64::from(at) + 1) * u64::from(old) * ONE / (2 * u64::from(new));
            let last = u64::from(old.saturating_sub(1));
            let from = centre.saturating_sub(ONE / 2).min(last * ONE);
            let first = from / ONE;
            (first as usize, (first + 1).min(last) as usize, from % ONE)
        };
        let columns: Vec<_> = (0..width).map(|x| neighbours(x, width, self.width)).collect();
        let samples = self.pixels.as_chunks::<3>().0;
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 3);
        for y in 0..height {
            let (above, below, down) = neighbours(y, height, self.height);
            let row = |row: usize| samples.get(row * self.width as usize..).unwrap_or_default();
            let (above, below) = (row(above), row(below));
            for &(left, right, across) in &columns {
                let corners = [
                    (above, left, (ONE - across) * (ONE - down)),
                    (above, right, across * (ONE - down)),
                    (below, left, (ONE - across) * down),
                    (below, right, across * down),
                ];
                let mut sums = [0; 3];
                for (row, x, weight) in corners {
                    for (sum, &sample) in sums.iter_mut().zip(row.get(x).into_iter().flatten()) {
                        *sum += u64::from(sample) * weight;
                    }
                }
                pixels.extend(sums.map(|sum| ((sum + ONE * ONE / 2) / (ONE * ONE)) as u8));
            }
        }
        Self { width, height, pixels }
    }
}

impl Matrix {
    /// Shares of red and blue in the luma.
    pub(crate) const fn luma_shares(self) -> (f64, f64) {
        match self {
            Self::Bt709 => (0.2126, 0.0722),
            Self::Bt2020 => (0.2627, 0.0593),
            _ => (0.299, 0.114),
        }
    }
}

/// Fixed point factors of the conversion.
struct Coefficients {
    black: i32,
    luma: i32,
    red_v: i32,
    green_u: i32,
    green_v: i32,
    blue_u: i32,
}

impl Coefficients {
    fn new(matrix: Matrix, full_range: bool) -> Self {
        let (red, blue) = matrix.luma_shares();
        let green = 1.0 - red - blue;
        let (luma_scale, chroma_scale) = if full_range {
            (1.0, 1.0)
        } else {
            (255.0 / 219.0, 255.0 / 224.0)
        };
        let fixed = |value: f64| (value * f64::from(1 << FRACTION_BITS)).round() as i32;
        Self {
            black: if full_range { 0 } else { 16 },
            luma: fixed(luma_scale),
            red_v: fixed(2.0 * (1.0 - red) * chroma_scale),
            green_u: fixed(2.0 * blue * (1.0 - blue) / green * chroma_scale),
            green_v: fixed(2.0 * red * (1.0 - red) / green * chroma_scale),
            blue_u: fixed(2.0 * (1.0 - blue) * chroma_scale),
        }
    }

    fn convert(&self, y: u8, u: u8, v: u8) -> [u8; 3] {
        let y = (i32::from(y) - self.black) * self.luma + ROUNDING;
        let (u, v) = (i32::from(u) - 128, i32::from(v) - 128);
        [
            y + self.red_v * v,
            y - self.green_u * u - self.green_v * v,
            y + self.blue_u * u,
        ]
        .map(|value| (value >> FRACTION_BITS).clamp(0, 255) as u8)
    }
}

impl Plane {
    /// The sample as a part of its range.
    fn part(&self, index: usize, bit_depth: u8) -> f32 {
        const NEUTRAL: f32 = 0.5;
        let sample = match self {
            Self::U8(samples) => samples.get(index).copied().map(u16::from),
            Self::U16(samples) => samples.get(index).copied(),
        };
        sample.map_or(NEUTRAL, |sample| f32::from(sample) / f32::from(bit_depth).exp2())
    }

    /// The sample reduced to 8 bits, mid grey where the plane has none.
    fn sample8(&self, index: usize, bit_depth: u8) -> u8 {
        const MID_GREY: u8 = 128;
        match self {
            Self::U8(samples) => samples.get(index).copied(),
            Self::U16(samples) => samples
                .get(index)
                .map(|&sample| (sample >> (bit_depth.saturating_sub(8))) as u8),
        }
        .unwrap_or(MID_GREY)
    }
}

impl Frame {
    /// The picture as 8 bit RGB. High dynamic range becomes the usual one, see [`ColorChange`].
    pub fn to_rgb(&self) -> Result<imagia::Image, imagia::Error> {
        self.to_rgb_buffer().try_into()
    }

    /// The same with the [transparency](Self::alpha) as a fourth channel, which is 255 everywhere when there is none.
    pub fn to_rgba(&self) -> Result<imagia::Image, imagia::Error> {
        /// Samples that are missing count as this.
        const COVERED: u8 = u8::MAX;
        let RgbImage { width, height, pixels } = self.to_rgb_buffer();
        let alpha = match self.alpha_at(8) {
            Some(Plane::U8(samples)) => samples,
            _ => Vec::new(),
        };
        let alpha = alpha.into_iter().chain(std::iter::repeat(COVERED));
        let colors = pixels.as_chunks::<3>().0;
        let samples = colors.iter().zip(alpha);
        let samples = samples.flat_map(|(&[red, green, blue], alpha)| [red, green, blue, alpha]);
        imagia::Image::from_u8(width, height, imagia::ColorType::Rgba, samples.collect())
    }

    /// The same as a plain buffer, which the code of this crate and the borders of pictures work on.
    pub fn to_rgb_buffer(&self) -> RgbImage {
        let (width, height) = (self.width as usize, self.height as usize);
        let chroma_width = self.chroma.plane_size(self.width, self.height).0 as usize;
        let (step_x, step_y) = self.chroma.steps();
        let (step_x, step_y) = (step_x as usize, step_y as usize);
        let matrix = self.assumed_matrix();
        let coefficients = Coefficients::new(matrix, self.color.full_range);
        let [luma, chroma_u, chroma_v] = &self.planes;
        let change = ColorChange::for_screen(self.color, self.bit_depth);
        let mut pixels = Vec::with_capacity(width * height * 3);
        for row in 0..height {
            if let Some(change) = &change {
                let chroma_start = row / step_y * chroma_width;
                let line = [
                    (luma, row * width, 1),
                    (chroma_u, chroma_start, step_x),
                    (chroma_v, chroma_start, step_x),
                ];
                let parts = line.map(|(plane, start, step)| {
                    let places = (0..width).map(|column| start + column / step);
                    places.map(|place| plane.part(place, self.bit_depth)).collect()
                });
                change.line_to_rgb(parts, &mut pixels);
                continue;
            }
            for column in 0..width {
                let chroma_index = row / step_y * chroma_width + column / step_x;
                let y = luma.sample8(row * width + column, self.bit_depth);
                let u = chroma_u.sample8(chroma_index, self.bit_depth);
                let v = chroma_v.sample8(chroma_index, self.bit_depth);
                pixels.extend(if matrix == Matrix::Identity {
                    [v, y, u]
                } else {
                    coefficients.convert(y, u, v)
                });
            }
        }
        RgbImage {
            width: self.width,
            height: self.height,
            pixels,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::common::media::{Chroma, ColorInfo, Rotation};

    fn one_pixel(y: u8, u: u8, v: u8, full_range: bool) -> Vec<u8> {
        Frame {
            width: 1,
            height: 1,
            chroma: Chroma::Yuv420,
            bit_depth: 8,
            color: ColorInfo::of_matrix(full_range, Matrix::Bt601),
            pixel_aspect: None,
            pts: None,
            damaged: false,
            lost_blocks: None,
            planes: [y, u, v].map(|sample| Plane::U8(vec![sample])),
            alpha: None,
        }
        .to_rgb_buffer()
        .pixels
    }

    #[test]
    fn transparency_is_the_fourth_channel() {
        let mut frame = Frame {
            width: 2,
            height: 1,
            chroma: Chroma::Monochrome,
            bit_depth: 8,
            color: ColorInfo::of_matrix(true, Matrix::Bt601),
            pixel_aspect: None,
            pts: None,
            damaged: false,
            lost_blocks: None,
            planes: [vec![0, 255], Vec::new(), Vec::new()].map(Plane::U8),
            alpha: Some(Plane::U8(vec![7, 9])),
        };
        let pixels = |frame: &Frame| frame.to_rgba().unwrap().as_u8().unwrap().to_vec();
        assert_eq!(pixels(&frame), [0, 0, 0, 7, 255, 255, 255, 9]);
        frame.alpha = None;
        assert_eq!(pixels(&frame), [0, 0, 0, 255, 255, 255, 255, 255]);
    }

    #[test]
    fn chroma_of_four_columns() {
        let luma = |count| Plane::U8(vec![128; count]);
        let frame = Frame {
            width: 5,
            height: 2,
            chroma: Chroma::Yuv411,
            bit_depth: 8,
            color: ColorInfo::of_matrix(true, Matrix::Bt601),
            pixel_aspect: None,
            pts: None,
            damaged: false,
            lost_blocks: None,
            planes: [luma(10), luma(4), Plane::U8(vec![128, 228, 28, 128])],
            alpha: None,
        };
        let pixels = frame.to_rgb_buffer().pixels;
        let reds: Vec<u8> = pixels.iter().step_by(3).copied().collect();
        assert_eq!(reds, [128, 128, 128, 128, 255, 0, 0, 0, 0, 128]);
    }

    #[test]
    fn turning_and_scaling() {
        let image = RgbImage {
            width: 2,
            height: 1,
            pixels: vec![10, 10, 10, 20, 20, 20],
        };
        let turned = image.clone().turned(Orientation::turned(Rotation::Clockwise90));
        assert_eq!((turned.width, turned.height), (1, 2));
        assert_eq!(turned.pixels, [10, 10, 10, 20, 20, 20]);
        assert_eq!(turned.turned(Orientation::turned(Rotation::Clockwise270)), image);
        assert_eq!(
            image.clone().turned(Orientation::turned(Rotation::Half)).pixels,
            [20, 20, 20, 10, 10, 10]
        );
        let small = image.fitted(1, 1);
        assert_eq!((small.width, small.height, small.pixels), (1, 1, vec![15; 3]));
    }

    #[test]
    fn wide_samples_make_a_wider_picture() {
        let image = RgbImage {
            width: 2,
            height: 1,
            pixels: vec![0, 0, 0, 100, 100, 100],
        };
        let aspect = PixelAspect::new(2, 1).unwrap();
        let wide = image.clone().fitted_with_aspect(aspect, u32::MAX, u32::MAX);
        let greys: Vec<_> = wide.pixels.iter().step_by(3).copied().collect();
        assert_eq!((wide.width, wide.height, greys), (4, 1, vec![0, 25, 75, 100]));
        let small = image.fitted_with_aspect(aspect, 2, 2);
        assert_eq!((small.width, small.height), (2, 1));
    }

    #[test]
    fn known_colours() {
        assert_eq!(one_pixel(16, 128, 128, false), [0, 0, 0]);
        assert_eq!(one_pixel(235, 128, 128, false), [255, 255, 255]);
        assert_eq!(one_pixel(81, 90, 240, false), [254, 0, 0]);
        assert_eq!(one_pixel(76, 85, 255, true), [254, 0, 0]);
    }
}
