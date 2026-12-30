//! How far the samples of two pictures are from each other.

use std::ops::AddAssign;

use super::{Qualities, Quality};
use crate::{
    decoders::common::{Scaler, parallel},
    error::{Error, Result},
    media::{ColorInfo, Frame, Matrix, Plane},
};

/// Side of the squares that SSIM looks at, and how far they are apart.
const WINDOW: usize = 8;
const WINDOW_STEP: usize = 4;
/// The constants of the paper on SSIM (Wang et al. 2004), as shares of the largest sample.
const LUMINANCE_STABILITY: f64 = 0.01;
const CONTRAST_STABILITY: f64 = 0.03;

/// Sums over samples, those of the errors in squares of the largest sample.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Sums {
    error: f64,
    ssim: f64,
    samples: f64,
}

impl AddAssign for Sums {
    fn add_assign(&mut self, other: Self) {
        self.error += other.error;
        self.ssim += other.ssim;
        self.samples += other.samples;
    }
}

impl Sums {
    fn quality(self) -> Option<Quality> {
        (self.samples > 0.0).then(|| Quality {
            psnr: if self.error > 0.0 {
                10.0 * (self.samples / self.error).log10()
            } else {
                f64::INFINITY
            },
            ssim: self.ssim / self.samples,
        })
    }
}

pub(super) fn qualities(planes: &[Sums; 3]) -> Qualities {
    let mut all = Sums::default();
    for &plane in planes {
        all += plane;
    }
    Qualities {
        planes: planes.map(Sums::quality),
        all: all.quality(),
    }
}

/// Samples of a plane and by how many bits they are lifted to the depth of the comparison.
struct Samples<'a, T> {
    samples: &'a [T],
    shift: u32,
}

impl<T: Copy + Into<u32>> Samples<'_, T> {
    fn lift(&self, sample: T) -> u64 {
        u64::from(sample.into() << self.shift)
    }
}

/// `peak` is the largest sample.
fn compare_samples<A, B>(
    one: &Samples<'_, A>,
    other: &Samples<'_, B>,
    (width, height): (usize, usize),
    peak: f64,
    threads: usize,
) -> Sums
where
    A: Copy + Into<u32> + Sync,
    B: Copy + Into<u32> + Sync,
{
    /// Rows of squares that a thread takes at once.
    const BAND: usize = 32;
    if width == 0 || height == 0 {
        return Sums::default();
    }
    let pairs = one.samples.iter().zip(other.samples);
    let error: u64 = pairs.map(|(&a, &b)| one.lift(a).abs_diff(other.lift(b)).pow(2)).sum();
    let (columns, rows) = (width.min(WINDOW), height.min(WINDOW));
    let tops: Vec<usize> = (0..=height - rows).step_by(WINDOW_STEP).collect();
    let windows = tops.len() * (0..=width - columns).step_by(WINDOW_STEP).count();
    let of_row = |top: usize| -> f64 {
        let lefts = (0..=width - columns).step_by(WINDOW_STEP);
        let of_window = |left: usize| {
            let mut window = Window::default();
            let ones = one.samples.chunks_exact(width).skip(top).take(rows);
            let others = other.samples.chunks_exact(width).skip(top);
            for (ones, others) in ones.zip(others) {
                for (&a, &b) in ones.iter().zip(others).skip(left).take(columns) {
                    window.add(one.lift(a), other.lift(b));
                }
            }
            window.ssim(columns * rows, peak)
        };
        lefts.map(of_window).sum()
    };
    // the bands do not depend on the number of threads, and so neither do the rounded sums
    let bands = parallel::map(threads, tops.chunks(BAND).collect(), |tops| {
        tops.iter().map(|&top| of_row(top)).sum::<f64>()
    });
    let samples = (width * height) as f64;
    Sums {
        error: error as f64 / (peak * peak),
        ssim: bands.into_iter().sum::<f64>() / windows as f64 * samples,
        samples,
    }
}

/// Sums of the samples of both pictures, of their squares and of their products.
#[derive(Default)]
struct Window {
    a: u64,
    b: u64,
    aa: u64,
    bb: u64,
    ab: u64,
}

impl Window {
    const fn add(&mut self, a: u64, b: u64) {
        self.a += a;
        self.b += b;
        self.aa += a * a;
        self.bb += b * b;
        self.ab += a * b;
    }

    fn ssim(&self, count: usize, peak: f64) -> f64 {
        let luminance_floor = (LUMINANCE_STABILITY * peak).powi(2);
        let contrast_floor = (CONTRAST_STABILITY * peak).powi(2);
        let count = count as f64;
        let degrees = (count - 1.0).max(1.0);
        let (mean_a, mean_b) = (self.a as f64 / count, self.b as f64 / count);
        let spread = |products: u64, one: f64, other: f64| (products as f64 - one * other * count) / degrees;
        let variances = spread(self.aa, mean_a, mean_a) + spread(self.bb, mean_b, mean_b);
        let covariance = spread(self.ab, mean_a, mean_b);
        (2.0 * mean_a * mean_b + luminance_floor) * (2.0 * covariance + contrast_floor)
            / ((mean_a * mean_a + mean_b * mean_b + luminance_floor) * (variances + contrast_floor))
    }
}

/// Samples of the limited range as those of a video of the full range with `like` bits, in more bits so that rounding is no
/// error worth telling.
fn in_full_range(frame: &Frame, like: u8) -> Frame {
    const LEAST_DEPTH: u8 = 12;
    /// Black, and how far white is from it; the same for the ends of chroma. All in 8 bits.
    const BLACK: f64 = 16.0;
    const LUMA_RANGE: f64 = 219.0;
    const CHROMA_RANGE: f64 = 224.0;
    let depth = LEAST_DEPTH.max(like).max(frame.bit_depth);
    let power = |bits: u8| f64::from(1_u32 << bits);
    let (unit, full) = (power(frame.bit_depth.saturating_sub(8)), power(like) - 1.0);
    let lift = power(depth - like);
    let converted = |plane: &Plane, is_chroma: bool| {
        let (from, range, to) = if is_chroma {
            (power(frame.bit_depth - 1), CHROMA_RANGE, power(like - 1))
        } else {
            (BLACK * unit, LUMA_RANGE, 0.0)
        };
        let factor = full / (range * unit);
        let most = power(depth) - 1.0;
        let convert = |sample: u16| {
            (((f64::from(sample) - from) * factor + to) * lift)
                .round()
                .clamp(0.0, most) as u16
        };
        Plane::U16(match plane {
            Plane::U8(samples) => samples.iter().map(|&sample| convert(sample.into())).collect(),
            Plane::U16(samples) => samples.iter().map(|&sample| convert(sample)).collect(),
        })
    };
    let has_chroma = frame.color.matrix != Matrix::Identity;
    let [first, second, third] = &frame.planes;
    Frame {
        width: frame.width,
        height: frame.height,
        chroma: frame.chroma,
        bit_depth: depth,
        color: ColorInfo {
            full_range: true,
            ..frame.color
        },
        pixel_aspect: frame.pixel_aspect,
        pts: frame.pts,
        damaged: frame.damaged,
        lost_blocks: frame.lost_blocks,
        planes: [
            converted(first, false),
            converted(second, has_chroma),
            converted(third, has_chroma),
        ],
        alpha: None,
    }
}

pub(super) fn compare_frames(one: &Frame, other: &Frame, threads: usize) -> Result<[Sums; 3]> {
    let size = (one.width, one.height);
    if size != (other.width, other.height) {
        return Err(Error::Unsupported(format!(
            "comparing pictures of {}x{} with those of {}x{}",
            one.width, one.height, other.width, other.height
        )));
    }
    match (one.color.full_range, other.color.full_range) {
        (false, true) => return compare_frames(&in_full_range(one, other.bit_depth), other, threads),
        (true, false) => return compare_frames(one, &in_full_range(other, one.bit_depth), threads),
        _ => {}
    }
    let depth = one.bit_depth.max(other.bit_depth);
    let peak = f64::from((1_u32 << depth) - 1);
    let shifts = [one, other].map(|frame| u32::from(depth - frame.bit_depth));
    let chroma_size = if one.chroma == other.chroma {
        one.chroma.plane_size(one.width, one.height)
    } else {
        (0, 0)
    };
    let mut sums = [Sums::default(); 3];
    let planes = one.planes.iter().zip(&other.planes);
    for ((sum, (a, b)), (width, height)) in sums.iter_mut().zip(planes).zip([size, chroma_size, chroma_size]) {
        let size = (width as usize, height as usize);
        *sum = match (a, b) {
            (Plane::U8(a), Plane::U8(b)) => compare_planes(a, b, shifts, size, peak, threads),
            (Plane::U8(a), Plane::U16(b)) => compare_planes(a, b, shifts, size, peak, threads),
            (Plane::U16(a), Plane::U8(b)) => compare_planes(a, b, shifts, size, peak, threads),
            (Plane::U16(a), Plane::U16(b)) => compare_planes(a, b, shifts, size, peak, threads),
        };
    }
    Ok(sums)
}

fn compare_planes<A, B>(a: &[A], b: &[B], shifts: [u32; 2], size: (usize, usize), peak: f64, threads: usize) -> Sums
where
    A: Copy + Into<u32> + Sync,
    B: Copy + Into<u32> + Sync,
{
    let [shift_a, shift_b] = shifts;
    let one = Samples {
        samples: a,
        shift: shift_a,
    };
    let other = Samples {
        samples: b,
        shift: shift_b,
    };
    compare_samples(&one, &other, size, peak, threads)
}

pub(super) fn in_size_of(wanted: &Frame, frame: Frame, scaler: &mut Option<Scaler>) -> Frame {
    let sizes = ((frame.width, frame.height), (wanted.width, wanted.height));
    if sizes.0 == sizes.1 {
        return frame;
    }
    let scaler = match &mut *scaler {
        Some(scaler) if scaler.sizes() == sizes && scaler.chroma() == frame.chroma => scaler,
        other => other.insert(Scaler::with_chroma(sizes.0, sizes.1, frame.chroma)),
    };
    scaler.scale(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::Chroma;

    const TOLERANCE: f64 = 1e-4;

    fn flat(bit_depth: u8, luma: u16, chroma: Chroma) -> Frame {
        let (width, height) = (18, 10);
        let (chroma_width, chroma_height) = chroma.plane_size(width, height);
        let plane = |sample: u16, count: u32| {
            let samples = vec![sample; count as usize];
            if bit_depth == 8 {
                Plane::U8(samples.into_iter().map(|sample| sample as u8).collect())
            } else {
                Plane::U16(samples)
            }
        };
        let gray = 1 << (bit_depth - 1);
        Frame {
            width,
            height,
            chroma,
            bit_depth,
            color: ColorInfo::default(),
            pixel_aspect: None,
            pts: None,
            damaged: false,
            lost_blocks: None,
            planes: [
                plane(luma, width * height),
                plane(gray, chroma_width * chroma_height),
                plane(gray, chroma_width * chroma_height),
            ],
            alpha: None,
        }
    }

    fn compared(one: &Frame, other: &Frame) -> Qualities {
        qualities(&compare_frames(one, other, 1).unwrap())
    }

    fn assert_equal(quality: Option<Quality>) {
        let quality = quality.unwrap();
        assert!(
            quality.psnr.is_infinite() && (quality.ssim - 1.0).abs() < TOLERANCE,
            "{quality:?}"
        );
    }

    #[test]
    fn flat_pictures_have_known_results() {
        let quality = compared(&flat(8, 100, Chroma::Yuv420), &flat(8, 110, Chroma::Yuv420));
        let luma = quality.planes[0].unwrap();
        // 10 * log10(255^2 / 10^2), and (2 * 100 * 110 + c) / (100^2 + 110^2 + c) with c = 2.55^2
        assert!((luma.psnr - 28.1308).abs() < TOLERANCE, "{luma:?}");
        assert!((luma.ssim - 0.995_476).abs() < TOLERANCE, "{luma:?}");
        assert_equal(quality.planes[1]);
        // a third of the samples have no error
        let all = quality.all.unwrap();
        assert!((all.psnr - 29.8917).abs() < TOLERANCE, "{all:?}");
    }

    #[test]
    fn depths_are_evened_out() {
        let quality = compared(&flat(8, 100, Chroma::Yuv420), &flat(10, 400, Chroma::Yuv420));
        quality.planes.into_iter().for_each(assert_equal);
    }

    #[test]
    fn threads_change_nothing() {
        let picture = |step: usize| {
            let mut frame = flat(8, 50, Chroma::Monochrome);
            (frame.width, frame.height) = (40, 1000);
            frame.planes[0] = Plane::U8((0..40 * 1000).map(|at| (at * step % 251) as u8).collect());
            frame
        };
        let (one, other) = (picture(7), picture(11));
        let [alone, together] = [1, 4].map(|threads| qualities(&compare_frames(&one, &other, threads).unwrap()));
        assert_eq!(alone, together);
        assert!(alone.all.unwrap().ssim < 0.9);
    }

    #[test]
    fn ranges_are_evened_out() {
        let full = |bit_depth, luma| Frame {
            color: ColorInfo {
                full_range: true,
                ..ColorInfo::default()
            },
            ..flat(bit_depth, luma, Chroma::Yuv420)
        };
        // black, white and a grey that both ranges have
        for (limited, luma) in [(16, 0), (235, 255), (89, 85)] {
            let limited = flat(8, limited, Chroma::Yuv420);
            for quality in [compared(&limited, &full(8, luma)), compared(&full(8, luma), &limited)] {
                quality.planes.into_iter().for_each(assert_equal);
            }
        }
        compared(&flat(10, 940, Chroma::Yuv420), &full(10, 1023))
            .planes
            .into_iter()
            .for_each(assert_equal);
    }

    #[test]
    fn chroma_counts_only_with_the_same_subsampling() {
        let quality = compared(&flat(8, 50, Chroma::Yuv420), &flat(8, 50, Chroma::Yuv422));
        assert_equal(quality.planes[0]);
        assert_eq!(quality.planes[1..], [None; 2]);
        let gray = compared(&flat(8, 50, Chroma::Monochrome), &flat(8, 50, Chroma::Monochrome));
        assert_eq!(gray.planes[1..], [None; 2]);
    }

    #[test]
    fn other_sizes_are_refused_or_scaled() {
        let frame = flat(8, 50, Chroma::Yuv420);
        let small = frame.clone().cropped(16, 8);
        assert!(matches!(compare_frames(&frame, &small, 1), Err(Error::Unsupported(_))));
        let mut scaler = None;
        for _ in 0..2 {
            let scaled = in_size_of(&frame, small.clone(), &mut scaler);
            compared(&frame, &scaled).planes.into_iter().for_each(assert_equal);
        }
    }
}
