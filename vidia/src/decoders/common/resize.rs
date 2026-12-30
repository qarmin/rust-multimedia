//! Pictures in another size.

use crate::decoders::common::media::{Chroma, Frame, Plane};

const WEIGHT_BITS: u32 = 14;
const ONE: f64 = (1 << WEIGHT_BITS) as f64;
/// Samples on each side that count for a new one when the size stays the same; more when it shrinks.
const REACH: f64 = 3.0;

/// How the samples of a line of the new size come from those of the old one.
#[derive(Debug, Clone)]
struct Line {
    from: usize,
    /// Weights of each new sample.
    taps: usize,
    starts: Vec<usize>,
    weights: Vec<i32>,
}

/// The window of Lanczos around a sinc.
fn lanczos(distance: f64) -> f64 {
    if distance.abs() >= REACH {
        return 0.0;
    }
    let sinc = |x: f64| {
        if x == 0.0 { 1.0 } else { x.sin() / x }
    };
    let angle = distance * std::f64::consts::PI;
    sinc(angle) * sinc(angle / REACH)
}

impl Line {
    /// Both lines show the same thing from edge to edge.
    fn new(from: usize, to: usize) -> Self {
        const HALF: f64 = 0.5;
        let step = from as f64 / to.max(1) as f64;
        // a smaller picture has to average over all samples that fall together
        let stretch = step.max(1.0);
        let taps = ((REACH * stretch).ceil() as usize * 2).min(from).max(1);
        let mut line = Self {
            from,
            taps,
            starts: Vec::with_capacity(to),
            weights: Vec::with_capacity(to * taps),
        };
        for place in 0..to {
            let center = (place as f64 + HALF) * step;
            let first = (center - taps as f64 * HALF).round().max(0.0) as usize;
            let first = first.min(from - taps);
            let weights: Vec<f64> = (first..first + taps)
                .map(|sample| lanczos((sample as f64 + HALF - center) / stretch))
                .collect();
            let sum: f64 = weights.iter().sum();
            let mut rounded: Vec<i32> = weights
                .iter()
                .map(|weight| (weight / sum * ONE).round() as i32)
                .collect();
            // flat areas keep their value
            let missing = ONE as i32 - rounded.iter().sum::<i32>();
            if let Some(largest) = rounded.iter_mut().max() {
                *largest += missing;
            }
            line.starts.push(first);
            line.weights.extend(rounded);
        }
        line
    }

    fn places(&self) -> impl Iterator<Item = (usize, &[i32])> {
        self.starts.iter().copied().zip(self.weights.chunks_exact(self.taps))
    }
}

trait Sample: Copy + Into<i32> {
    /// Of a value that is in its range.
    fn of(value: i32) -> Self;
}

impl Sample for u8 {
    fn of(value: i32) -> Self {
        value as Self
    }
}

impl Sample for u16 {
    fn of(value: i32) -> Self {
        value as Self
    }
}

/// Changes one plane.
#[derive(Debug, Clone)]
struct PlaneScaler {
    across: Line,
    down: Line,
    /// A new row before it gets its width, first as weighted sums.
    row: Vec<i32>,
}

fn rounded(sum: i32, most: i32) -> i32 {
    ((sum + (1 << (WEIGHT_BITS - 1))) >> WEIGHT_BITS).clamp(0, most)
}

impl PlaneScaler {
    fn new(from: (usize, usize), to: (usize, usize)) -> Self {
        Self {
            across: Line::new(from.0, to.0),
            down: Line::new(from.1, to.1),
            row: vec![0; from.0],
        }
    }

    /// The largest sample is `most`; the sums have room for 16 bits.
    fn scale<S: Sample>(&mut self, samples: &[S], most: i32) -> Vec<S> {
        if samples.is_empty() {
            return Vec::new();
        }
        let width = self.across.from;
        let mut out = Vec::with_capacity(self.across.starts.len() * self.down.starts.len());
        for (first, weights) in self.down.places() {
            self.row.fill(0);
            let rows = samples.chunks_exact(width).skip(first);
            for (row, &weight) in rows.zip(weights).filter(|(_, weight)| **weight != 0) {
                for (sum, &sample) in self.row.iter_mut().zip(row) {
                    *sum += weight * sample.into();
                }
            }
            for sum in &mut self.row {
                *sum = rounded(*sum, most);
            }
            out.extend(self.across.places().map(|(first, weights)| {
                let samples = self.row.get(first..).unwrap_or_default().iter();
                let sum = samples.zip(weights).map(|(&sample, &weight)| weight * sample).sum();
                S::of(rounded(sum, most))
            }));
        }
        out
    }
}

/// Brings pictures to one size, sharp and without moire.
#[derive(Debug, Clone)]
pub struct Scaler {
    from: (u32, u32),
    to: (u32, u32),
    subsampling: Chroma,
    luma: PlaneScaler,
    chroma: PlaneScaler,
}

fn sides((width, height): (u32, u32)) -> (usize, usize) {
    (width.max(1) as usize, height.max(1) as usize)
}

impl Scaler {
    /// For pictures of 4:2:0.
    pub fn new(from: (u32, u32), to: (u32, u32)) -> Self {
        Self::with_chroma(from, to, Chroma::Yuv420)
    }

    pub fn with_chroma(from: (u32, u32), to: (u32, u32), subsampling: Chroma) -> Self {
        let chroma = |(width, height)| sides(subsampling.plane_size(width, height));
        Self {
            from,
            to,
            subsampling,
            luma: PlaneScaler::new(sides(from), sides(to)),
            chroma: PlaneScaler::new(chroma(from), chroma(to)),
        }
    }

    /// Sizes that it was made for: the old and the new one.
    pub const fn sizes(&self) -> ((u32, u32), (u32, u32)) {
        (self.from, self.to)
    }

    pub const fn chroma(&self) -> Chroma {
        self.subsampling
    }

    /// Returns pictures of another size or with other samples than expected as they are.
    pub fn scale(&mut self, frame: Frame) -> Frame {
        if self.from == self.to || (frame.width, frame.height) != self.from || frame.chroma != self.subsampling {
            return frame;
        }
        let most = i32::from(u16::MAX >> (u16::BITS - u32::from(frame.bit_depth).clamp(1, u16::BITS)));
        let [luma, chroma_u, chroma_v] = &frame.planes;
        let scale = |scaler: &mut PlaneScaler, plane: &Plane| match plane {
            Plane::U8(samples) => Plane::U8(scaler.scale(samples, most)),
            Plane::U16(samples) => Plane::U16(scaler.scale(samples, most)),
        };
        let planes = [
            scale(&mut self.luma, luma),
            scale(&mut self.chroma, chroma_u),
            scale(&mut self.chroma, chroma_v),
        ];
        let alpha = frame.alpha.as_ref().map(|alpha| scale(&mut self.luma, alpha));
        Frame {
            width: self.to.0,
            height: self.to.1,
            planes,
            alpha,
            ..frame
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::common::media::ColorInfo;

    fn scaled(from: (usize, usize), to: (usize, usize), sample: impl Fn(usize, usize) -> u8) -> Vec<u8> {
        let samples: Vec<_> = (0..from.0 * from.1)
            .map(|index| sample(index % from.0, index / from.0))
            .collect();
        PlaneScaler::new(from, to).scale(&samples, 255)
    }

    #[test]
    fn flat_pictures_stay_flat() {
        for to in [(1, 1), (2, 3), (16, 9), (17, 40), (64, 64)] {
            for from in [(1, 1), (2, 2), (5, 7), (33, 18)] {
                let out = scaled(from, to, |_, _| 200);
                assert_eq!(out.len(), to.0 * to.1);
                assert!(out.iter().all(|&sample| sample == 200), "{from:?} {to:?}");
            }
        }
    }

    #[test]
    fn the_same_size_changes_nothing() {
        let sample = |x: usize, y: usize| (x * 37 + y * 91) as u8;
        let out = scaled((19, 11), (19, 11), sample);
        assert!(
            out.iter()
                .enumerate()
                .all(|(index, &new)| new == sample(index % 19, index / 19))
        );
    }

    #[test]
    fn slopes_stay_in_place() {
        let out = scaled((64, 4), (32, 4), |x, _| (x * 3) as u8);
        for (x, &sample) in out.iter().enumerate().take(28).skip(4) {
            let wanted = (x as f64 * 2.0 + 0.5) * 3.0;
            assert!((f64::from(sample) - wanted).abs() <= 1.0, "{x}: {sample} for {wanted}");
        }
    }

    #[test]
    fn fine_stripes_become_grey() {
        let out = scaled((120, 1), (30, 1), |x, _| if x % 2 == 0 { 0 } else { 200 });
        assert!(
            out.iter().take(26).skip(4).all(|&sample| (95..=105).contains(&sample)),
            "{out:?}"
        );
    }

    #[test]
    fn every_subsampling_keeps_its_planes() {
        let (from, to) = ((8, 6), (13, 9));
        for chroma in [Chroma::Monochrome, Chroma::Yuv420, Chroma::Yuv422, Chroma::Yuv444] {
            let samples = |(width, height): (u32, u32)| Plane::U8(vec![90; (width * height) as usize]);
            let planes = |size: (u32, u32)| {
                let small = chroma.plane_size(size.0, size.1);
                [samples(size), samples(small), samples(small)]
            };
            let frame = Frame {
                width: from.0,
                height: from.1,
                chroma,
                bit_depth: 8,
                color: ColorInfo::default(),
                pixel_aspect: None,
                pts: None,
                damaged: false,
                lost_blocks: None,
                planes: planes(from),
                alpha: None,
            };
            let out = Scaler::with_chroma(from, to, chroma).scale(frame);
            assert_eq!((out.width, out.height), to);
            assert_eq!(out.planes, planes(to), "{chroma:?}");
        }
    }

    #[test]
    fn deep_samples_keep_their_range() {
        let stripes: Vec<u16> = (0..64 * 8).map(|at| if at % 8 < 4 { 0 } else { 1023 }).collect();
        let out = PlaneScaler::new((64, 8), (150, 5)).scale(&stripes, 1023);
        assert_eq!(out.iter().max(), Some(&1023));
        assert_eq!(
            PlaneScaler::new((64, 8), (3, 3)).scale(&[u16::MAX; 64 * 8], 0xFFFF),
            [u16::MAX; 9]
        );
    }
}
