//! Pictures as cosine coefficients: planes cut into blocks in the order of the scan.

use std::f32::consts::PI;

use crate::encoders::{
    common::{EncoderConfig, Frame, Sampling},
    mjpeg::BLOCK,
};

pub const COEFFICIENTS: usize = BLOCK * BLOCK;
/// Coefficients row after row, the lowest frequencies first.
pub type Coefficients = [f32; COEFFICIENTS];

/// The blocks of a macroblock: those of luma, then one of each chroma plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    /// Blocks of luma side by side and one below the other.
    pub across: usize,
    pub down: usize,
    /// Macroblocks in a row of the picture and in a column.
    pub columns: usize,
    pub rows: usize,
}

impl Layout {
    const CHROMA_BLOCKS: usize = 2;

    pub fn new(config: &EncoderConfig) -> Self {
        let (across, down) = match config.sampling {
            Sampling::Yuv420 => (2, 2),
            Sampling::Yuv422 => (2, 1),
            Sampling::Yuv444 => (1, 1),
        };
        Self {
            across,
            down,
            columns: (config.width as usize).div_ceil(across * BLOCK),
            rows: (config.height as usize).div_ceil(down * BLOCK),
        }
    }

    pub const fn luma_blocks(self) -> usize {
        self.across * self.down
    }

    /// Of one macroblock.
    pub const fn blocks(self) -> usize {
        self.luma_blocks() + Self::CHROMA_BLOCKS
    }

    /// The chroma plane of a block, counted from the first one of the picture; `None` for luma.
    pub const fn plane(self, block: usize) -> Option<usize> {
        (block % self.blocks()).checked_sub(self.luma_blocks())
    }
}

const LEVELS: usize = 256;
const MIDDLE: f32 = 128.0;

/// `[position][frequency]`
type Cosines = [[f32; BLOCK]; BLOCK];

fn cosines() -> Cosines {
    let position = |x: usize| {
        std::array::from_fn(|u: usize| {
            let scale = if u == 0 { (1.0_f32 / 8.0).sqrt() } else { 0.5 };
            scale * ((2 * x + 1) as f32 * u as f32 * PI / 16.0).cos()
        })
    };
    std::array::from_fn(position)
}

fn add_scaled(sum: &mut [f32; BLOCK], row: &[f32; BLOCK], factor: f32) {
    for (sum, value) in sum.iter_mut().zip(row) {
        *sum += value * factor;
    }
}

fn forward_dct(samples: &[[f32; BLOCK]; BLOCK], cosines: &Cosines) -> Coefficients {
    let mut out = [[0.0; BLOCK]; BLOCK];
    for (line, position) in samples.iter().zip(cosines) {
        let mut row = [0.0; BLOCK];
        for (&sample, waves) in line.iter().zip(cosines) {
            add_scaled(&mut row, waves, sample);
        }
        for (out, &wave) in out.iter_mut().zip(position) {
            add_scaled(out, &row, wave);
        }
    }
    std::array::from_fn(|at| out[at / BLOCK][at % BLOCK])
}

/// A plane, the last row and column repeated outside, rescaled to full range.
struct Plane<'a> {
    samples: &'a [u8],
    width: usize,
    height: usize,
    /// What each sample stands for, around zero.
    values: [f32; LEVELS],
}

impl<'a> Plane<'a> {
    fn new(samples: &'a [u8], (width, height): (usize, usize), luma: bool, full_range: bool) -> Self {
        let value = |sample: f32| match (full_range, luma) {
            (true, _) => sample,
            (false, true) => ((sample - 16.0) * 255.0 / 219.0).clamp(0.0, 255.0),
            (false, false) => ((sample - 128.0) * 255.0 / 224.0 + 128.0).clamp(0.0, 255.0),
        };
        Self {
            samples,
            width,
            height,
            values: std::array::from_fn(|sample| value(sample as f32) - MIDDLE),
        }
    }

    fn block(&self, x0: usize, y0: usize) -> [[f32; BLOCK]; BLOCK] {
        std::array::from_fn(|y| {
            let start = (y0 + y).min(self.height - 1) * self.width;
            let line = &self.samples[start..start + self.width];
            std::array::from_fn(|x| self.values[usize::from(line[(x0 + x).min(self.width - 1)])])
        })
    }
}

/// All blocks of a frame in the order in which they are written.
pub fn transformed(frame: &Frame, config: &EncoderConfig) -> Vec<Coefficients> {
    let cosines = cosines();
    let layout = Layout::new(config);
    let size = (config.width as usize, config.height as usize);
    let chroma_size = config.sampling.chroma_size(config.width, config.height);
    let [luma, chroma_u, chroma_v] = &frame.planes;
    let luma = Plane::new(luma, size, true, frame.full_range);
    let chroma = [chroma_u, chroma_v].map(|samples| Plane::new(samples, chroma_size, false, frame.full_range));
    let mut out = vec![[0.0; COEFFICIENTS]; layout.columns * layout.rows * layout.blocks()];
    in_parts(&mut out, config.threads, |first, part| {
        for (number, block) in (first..).zip(part) {
            let (mcu, index) = (number / layout.blocks(), number % layout.blocks());
            let (x, y) = (mcu % layout.columns, mcu / layout.columns);
            let samples = match layout.plane(number) {
                None => luma.block(
                    (x * layout.across + index % layout.across) * BLOCK,
                    (y * layout.down + index / layout.across) * BLOCK,
                ),
                Some(plane) => chroma[plane].block(x * BLOCK, y * BLOCK),
            };
            *block = forward_dct(&samples, &cosines);
        }
    });
    out
}

/// Runs `work` on equal parts of `items` side by side, each with the number of its first item.
pub fn in_parts<T: Send>(items: &mut [T], threads: usize, work: impl Fn(usize, &mut [T]) + Sync) {
    /// Fewer than this are not worth a thread.
    const LEAST: usize = 1536;
    let size = items.len().div_ceil(threads.max(1)).max(LEAST);
    if items.len() <= size {
        work(0, items);
        return;
    }
    std::thread::scope(|scope| {
        for (number, part) in items.chunks_mut(size).enumerate() {
            let work = &work;
            scope.spawn(move || work(number * size, part));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_cover_every_item_once() {
        for (count, threads) in [(0, 4), (10, 4), (5000, 1), (5000, 3), (50_000, 12)] {
            let mut items = vec![0; count];
            in_parts(&mut items, threads, |first, part| {
                for (number, item) in (first..).zip(part) {
                    *item += number + 1;
                }
            });
            assert!(items.into_iter().eq(1..=count), "{count} {threads}");
        }
    }

    #[test]
    fn macroblocks_cover_the_picture() {
        let layout = |sampling| {
            let mut config = EncoderConfig::new(33, 17, 25);
            config.sampling = sampling;
            let layout = Layout::new(&config);
            (layout.columns, layout.rows, layout.blocks())
        };
        assert_eq!(Sampling::ALL.map(layout), [(3, 2, 6), (3, 3, 4), (5, 3, 3)]);
    }

    #[test]
    fn a_wave_becomes_one_coefficient() {
        let cosines = cosines();
        let samples = std::array::from_fn(|y| std::array::from_fn(|x| 100.0 * cosines[y][3] * cosines[x][5]));
        for (place, value) in forward_dct(&samples, &cosines).into_iter().enumerate() {
            let wanted = if place == 3 * BLOCK + 5 { 100.0 } else { 0.0 };
            assert!((value - wanted).abs() < 1e-3, "{place}: {value}");
        }
    }
}
