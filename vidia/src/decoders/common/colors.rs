//! Pictures with other colours that look the same as far as they can: high dynamic range for screens that do not know it,
//! and other matrices.

#![allow(
    clippy::indexing_slicing,
    reason = "places in the tables are limited to their sizes, and planes are checked before"
)]

mod dimming;

use std::borrow::Cow;

use dimming::{Colors, Dimming, USUAL_PEAK, USUAL_WHITE};

use crate::decoders::common::media::{Chroma, ColorInfo, Frame, HdrInfo, MasteringScreen, Matrix, Plane};

/// What the numbers of luma and chroma mean, which are parts of the range of samples.
#[derive(Debug, Clone, Copy)]
struct Scale {
    red: f32,
    blue: f32,
    black: f32,
    /// From black to white.
    luma: f32,
    /// Between the ends of chroma.
    chroma: f32,
}

const NEUTRAL: f32 = 0.5;

impl Scale {
    fn new(matrix: Matrix, is_full: bool, bit_depth: u8) -> Self {
        const STEPS: f32 = 256.0;
        let (red, blue) = matrix.luma_shares();
        let top = 1.0 - f32::from(bit_depth).exp2().recip();
        let (black, luma, chroma) = if is_full {
            (0.0, top, top)
        } else {
            (16.0 / STEPS, 219.0 / STEPS, 224.0 / STEPS)
        };
        Self {
            red: red as f32,
            blue: blue as f32,
            black,
            luma,
            chroma,
        }
    }

    /// What chroma adds to the luma of red, green and blue.
    fn colors_of(self, [blue, red]: [f32; 2]) -> [f32; 3] {
        let red = 2.0 * (1.0 - self.red) * (red - NEUTRAL) / self.chroma;
        let blue = 2.0 * (1.0 - self.blue) * (blue - NEUTRAL) / self.chroma;
        let green = -(self.red * red + self.blue * blue) / (1.0 - self.red - self.blue);
        [red, green, blue]
    }

    /// Without the range.
    fn brightness_of(self, [red, green, blue]: [f32; 3]) -> f32 {
        self.red * red + (1.0 - self.red - self.blue) * green + self.blue * blue
    }

    fn luma_of(self, colors: [f32; 3]) -> f32 {
        self.black + self.brightness_of(colors) * self.luma
    }

    fn chroma_of(self, colors: [f32; 3]) -> [f32; 2] {
        let luma = self.brightness_of(colors);
        let [red, _, blue] = colors;
        [
            NEUTRAL + (blue - luma) / (2.0 * (1.0 - self.blue)) * self.chroma,
            NEUTRAL + (red - luma) / (2.0 * (1.0 - self.red)) * self.chroma,
        ]
    }
}

/// The nearest whole number from 0 to `most`, which is below 65536.
#[inline]
fn whole(value: f32, most: f32) -> u16 {
    /// Next to it the last bit of a number is one, which is far faster than turning numbers into whole ones.
    const ONES: f32 = 8_388_608.0;
    (value.max(0.0).min(most) + ONES).to_bits() as u16
}

/// Changes the colours of pictures.
#[derive(Debug, Clone)]
pub struct ColorChange {
    old: Scale,
    new: Scale,
    dimming: Option<Dimming>,
    to: ColorInfo,
}

fn wide(plane: &Plane) -> Cow<'_, [u16]> {
    match plane {
        Plane::U8(samples) => samples.iter().map(|&sample| sample.into()).collect(),
        Plane::U16(samples) => Cow::Borrowed(samples),
    }
}

fn plane_of(samples: Vec<u16>, bit_depth: u8) -> Plane {
    if bit_depth > 8 {
        Plane::U16(samples)
    } else {
        Plane::U8(samples.into_iter().map(|sample| sample as u8).collect())
    }
}

impl ColorChange {
    /// High dynamic range for usual screens: BT.709 with a matrix, which is that of BT.709 for all codecs that can tell it.
    /// `hdr` tells how bright the film gets. `None` when `from` is something else, or RGB.
    pub fn to_standard_range(from: ColorInfo, hdr: HdrInfo, matrix: Matrix, bit_depth: u8) -> Option<Self> {
        const BT709: u8 = 1;
        if !from.is_high_dynamic_range() || from.matrix == Matrix::Identity {
            return None;
        }
        let told = hdr.content.map(|content| f64::from(content.max_content));
        let screen =
            |screen: MasteringScreen| f64::from(screen.max_luminance) / f64::from(MasteringScreen::LUMINANCE_UNITS);
        let peak = told.filter(|&peak| peak > 0.0).or_else(|| hdr.screen.map(screen));
        let peak = peak.unwrap_or(USUAL_PEAK).max(USUAL_WHITE);
        let old_matrix = if from.matrix == Matrix::Unspecified {
            Matrix::Bt2020
        } else {
            from.matrix
        };
        let to = ColorInfo {
            primaries: BT709,
            transfer: BT709,
            ..ColorInfo::of_matrix(false, matrix)
        };
        Some(Self {
            old: Scale::new(old_matrix, from.full_range, bit_depth),
            new: Scale::new(matrix, false, bit_depth),
            dimming: Some(Dimming::new(from, peak)),
            to,
        })
    }

    /// The same colours by another matrix, with the usual range. `None` when nothing would change, and for RGB.
    pub fn to_matrix(from: ColorInfo, matrix: Matrix, bit_depth: u8) -> Option<Self> {
        let is_known = !matches!(from.matrix, Matrix::Unspecified | Matrix::Identity);
        if !is_known || (from.matrix == matrix && !from.full_range) {
            return None;
        }
        let to = ColorInfo {
            full_range: false,
            matrix,
            ..from
        };
        Some(Self {
            old: Scale::new(from.matrix, from.full_range, bit_depth),
            new: Scale::new(matrix, false, bit_depth),
            dimming: None,
            to,
        })
    }

    /// For pictures on usual screens, where nothing tells about the light of the film.
    pub(crate) fn for_screen(from: ColorInfo, bit_depth: u8) -> Option<Self> {
        Self::to_standard_range(from, HdrInfo::default(), Matrix::Bt709, bit_depth)
    }

    /// Red, green and blue of 8 bits one after the other, for a line of luma, blue and red chroma as parts of their range.
    pub(crate) fn line_to_rgb(&self, mut line: Colors, pixels: &mut Vec<u8>) {
        const WHITE: f32 = 255.0;
        let [luma, blue, red] = &mut line;
        for ((luma, blue), red) in luma.iter_mut().zip(blue).zip(red) {
            let brightness = (*luma - self.old.black) / self.old.luma;
            let [more_red, more_green, more_blue] = self.old.colors_of([*blue, *red]);
            (*luma, *blue, *red) = (brightness + more_red, brightness + more_green, brightness + more_blue);
        }
        self.recolor(&mut line);
        let [red, green, blue] = &line;
        for ((red, green), blue) in red.iter().zip(green).zip(blue) {
            pixels.extend([red, green, blue].map(|part| (part * WHITE + 0.5) as u8));
        }
    }

    fn recolor(&self, colors: &mut Colors) {
        if let Some(dimming) = &self.dimming {
            dimming.apply(colors);
        }
    }

    /// The new colours for luma as parts of its range, with what chroma adds to it.
    fn new_colors(&self, luma: &[f32], from_chroma: &Colors) -> Colors {
        let (black, range) = (self.old.black, self.old.luma.recip());
        let mut colors = from_chroma.each_ref().map(|from_chroma| {
            let pairs = luma.iter().zip(from_chroma);
            pairs.map(|(luma, more)| (luma - black) * range + more).collect()
        });
        self.recolor(&mut colors);
        colors
    }

    /// The picture with samples of `bit_depth` bits, from 8 to 16. One whose planes do not fit its size stays as it is.
    pub fn apply(&self, frame: &Frame, bit_depth: u8) -> Frame {
        let bit_depth = bit_depth.clamp(8, 16);
        let (width, height) = (frame.width as usize, frame.height as usize);
        let (chroma_width, chroma_height) = frame.chroma.plane_size(frame.width, frame.height);
        let (chroma_width, chroma_height) = (chroma_width as usize, chroma_height as usize);
        let [luma, blue, red] = frame.planes.each_ref().map(wide);
        let fits = luma.len() >= width * height
            && [&blue, &red]
                .iter()
                .all(|plane| plane.len() >= chroma_width * chroma_height);
        if !fits || width == 0 || height == 0 {
            return frame.clone();
        }
        let part = f32::from(frame.bit_depth).exp2().recip();
        let new_range = f32::from(bit_depth).exp2();
        let sample = |part: f32| whole(part * new_range, new_range - 1.0);
        let is_grey = frame.chroma == Chroma::Monochrome;
        let (across, down) = frame.chroma.steps();
        let (across, down) = (across as usize, down as usize);
        let mut new_luma = Vec::with_capacity(width * height);
        let mut new_chroma = [(); 2].map(|()| Vec::with_capacity(chroma_width * chroma_height));
        let mut of_sites = [(); 3].map(|()| vec![0.0; width.div_ceil(across)]);
        for (row, lines) in luma[..width * height].chunks(width * down).enumerate() {
            if !is_grey {
                let start = row * chroma_width;
                for (site, (&blue, &red)) in blue[start..].iter().zip(&red[start..]).take(chroma_width).enumerate() {
                    let colors = self.old.colors_of([blue, red].map(|value| f32::from(value) * part));
                    for (all, color) in of_sites.iter_mut().zip(colors) {
                        all[site] = color;
                    }
                }
            }
            let of_pixels = of_sites.each_ref().map(|sites| {
                let mut wide = vec![0.0; width];
                for (pair, &color) in wide.chunks_mut(across).zip(sites) {
                    pair.fill(color);
                }
                wide
            });
            for line in lines.chunks(width) {
                let line: Vec<f32> = line.iter().map(|&old| f32::from(old) * part).collect();
                let [red, green, blue] = &self.new_colors(&line, &of_pixels);
                let new = red.iter().zip(green).zip(blue);
                new_luma.extend(new.map(|((&red, &green), &blue)| sample(self.new.luma_of([red, green, blue]))));
            }
            if is_grey {
                continue;
            }
            let (first, last) = (&lines[..width], &lines[lines.len() - width..]);
            let pairs = first.chunks(across).zip(last.chunks(across));
            let means = pairs.map(|(first, last)| {
                let sum: u32 = first.iter().chain(last).map(|&sample| u32::from(sample)).sum();
                sum as f32 / (2 * first.len()) as f32 * part
            });
            let [red, green, blue] = &self.new_colors(&means.collect::<Vec<f32>>(), &of_sites);
            for ((&red, &green), &blue) in red.iter().zip(green).zip(blue) {
                let new = self.new.chroma_of([red, green, blue]);
                for (plane, value) in new_chroma.iter_mut().zip(new) {
                    plane.push(sample(value));
                }
            }
        }
        let [new_blue, new_red] = new_chroma;
        Frame {
            width: frame.width,
            height: frame.height,
            chroma: frame.chroma,
            bit_depth,
            color: self.to,
            pixel_aspect: frame.pixel_aspect,
            pts: frame.pts,
            damaged: frame.damaged,
            lost_blocks: frame.lost_blocks,
            planes: [new_luma, new_blue, new_red].map(|plane| plane_of(plane, bit_depth)),
            alpha: frame.alpha_at(bit_depth),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        dimming::{SCREEN_GAMMA, pq},
        *,
    };
    use crate::decoders::common::media::ContentLight;

    const PQ: ColorInfo = ColorInfo {
        primaries: 9,
        transfer: 16,
        ..ColorInfo::of_matrix(false, Matrix::Bt2020)
    };

    fn flat(samples: [u16; 3], color: ColorInfo) -> Frame {
        Frame {
            width: 3,
            height: 3,
            chroma: Chroma::Yuv420,
            bit_depth: 10,
            color,
            pixel_aspect: None,
            pts: None,
            damaged: false,
            lost_blocks: None,
            planes: [
                Plane::U16(vec![samples[0]; 9]),
                Plane::U16(vec![samples[1]; 4]),
                Plane::U16(vec![samples[2]; 4]),
            ],
            alpha: None,
        }
    }

    fn first(frame: &Frame) -> [u16; 3] {
        frame.planes.each_ref().map(|plane| wide(plane)[0])
    }

    /// Luma of 10 bits for grey light.
    fn luma_of(light: f64) -> u16 {
        (64.0 + 876.0 * pq::signal(light)).round() as u16
    }

    #[test]
    fn grey_stays_grey_and_in_order() {
        let change = ColorChange::to_standard_range(PQ, HdrInfo::default(), Matrix::Bt709, 10).unwrap();
        let lights = [0.0, 1.0, 10.0, 50.0, 100.0, 203.0, 500.0, 1000.0, 4000.0];
        let new = lights.map(|light| first(&change.apply(&flat([luma_of(light), 512, 512], PQ), 8)));
        assert!(new.iter().all(|sample| sample[1..] == [128, 128]), "{new:?}");
        let luma = new.map(|sample| sample[0]);
        assert_eq!((luma[0], luma[7], luma[8]), (16, 235, 235));
        assert!(luma.is_sorted(), "{luma:?}");
        // dark and middle light is that of a screen whose white has 203 candelas
        for (light, luma) in lights.into_iter().zip(luma).take(4) {
            let wanted = 16.0 + 219.0 * (light / USUAL_WHITE).powf(1.0 / SCREEN_GAMMA);
            assert!((f64::from(luma) - wanted).abs() < 1.6, "{light}: {luma} for {wanted}");
        }
        assert!((200..225).contains(&luma[5]), "{luma:?}");
        // a film that is not that bright needs less room
        let dark = HdrInfo {
            screen: None,
            content: ContentLight::new(300, 100),
        };
        let change = ColorChange::to_standard_range(PQ, dark, Matrix::Bt709, 10).unwrap();
        assert!(first(&change.apply(&flat([luma_of(203.0), 512, 512], PQ), 8))[0] > luma[5]);
    }

    /// Red that both kinds of screens can show, in light of BT.2020 and in signals of BT.709.
    #[test]
    fn colours_stay_the_same() {
        let light = [0.6274, 0.0691, 0.0164].map(|share| 50.0 * share);
        let signal = light.map(|light| pq::signal(light) as f32);
        let old = Scale::new(Matrix::Bt2020, false, 10);
        let [blue, red] = old.chroma_of(signal);
        let samples = [old.luma_of(signal), blue, red].map(|part| (part * 1024.0).round() as u16);
        let change = ColorChange::to_standard_range(PQ, HdrInfo::default(), Matrix::Bt709, 10).unwrap();
        let new = change.apply(&flat(samples, PQ), 8).to_rgb_buffer();
        let wanted = 255.0 * (50.0 / USUAL_WHITE).powf(1.0 / SCREEN_GAMMA);
        assert!(
            (f64::from(new.pixels[0]) - wanted).abs() < 4.0,
            "{:?} for {wanted}",
            new.pixels
        );
        assert!(new.pixels[1] < 12 && new.pixels[2] < 12, "{:?}", new.pixels);
    }

    #[test]
    fn another_matrix_gives_the_same_colours() {
        let bt709 = ColorInfo::of_matrix(false, Matrix::Bt709);
        let change = ColorChange::to_matrix(bt709, Matrix::Bt601, 10).unwrap();
        for samples in [[500, 512, 512], [300, 600, 400], [700, 450, 580]] {
            let frame = flat(samples, bt709);
            let new = change.apply(&frame, 10);
            assert_eq!(new.color.matrix, Matrix::Bt601);
            let (old, new) = (frame.to_rgb_buffer(), new.to_rgb_buffer());
            let differs = |(old, new): (&u8, &u8)| old.abs_diff(*new) > 3;
            assert!(!old.pixels.iter().zip(&new.pixels).any(differs), "{old:?} {new:?}");
        }
        assert!(ColorChange::to_matrix(bt709, Matrix::Bt709, 10).is_none());
        assert!(ColorChange::to_standard_range(bt709, HdrInfo::default(), Matrix::Bt709, 10).is_none());
    }
}
