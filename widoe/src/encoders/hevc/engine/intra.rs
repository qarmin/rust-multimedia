//! Prediction of blocks from the samples around them.

pub use crate::decoders::hevc::steps::{DC, HORIZONTAL, PLANAR, VERTICAL};
use crate::{
    decoders::hevc::steps::{EDGE_LENGTH, Edge, IntraStyle, needs_smoothing, predict, smooth},
    encoders::hevc::engine::{frame::Frame, pixel::Pixel},
};

pub const MODES: u8 = 35;
pub const FIRST_ANGULAR: u8 = 2;
/// Side of the smallest blocks that become available together, in luma samples.
const UNIT: usize = 4;

const fn style_of(is_luma: bool, depth: u32) -> IntraStyle {
    IntraStyle {
        depth,
        // the smoothed edge is chosen here
        smooths_edge: false,
        smooths_strongly: false,
        softens_border: is_luma,
        softens_straight_border: is_luma,
    }
}

/// What a block is predicted from.
pub struct Surroundings<S> {
    log2_side: usize,
    plain: Edge<S>,
    /// Only for luma blocks of a size that has it.
    smoothed: Option<Edge<S>>,
    style: IntraStyle,
}

impl<S: Pixel> Surroundings<S> {
    /// The prediction in rows without gaps.
    pub fn predict(&mut self, mode: u8, target: &mut [S]) {
        let side = 1 << self.log2_side;
        let edge = match &mut self.smoothed {
            Some(smoothed) if needs_smoothing(mode, side) => smoothed,
            _ => &mut self.plain,
        };
        predict(target, side, self.log2_side, edge, mode, self.style);
    }
}

impl<S: Pixel> Frame<'_, S> {
    /// Position and size are those in the plane.
    pub fn surroundings(&self, plane: usize, (x, y): (usize, usize), log2_side: usize) -> Surroundings<S> {
        let is_luma = plane == 0;
        let side = 1 << log2_side;
        let shift = usize::from(!is_luma);
        let unit = UNIT >> shift;
        let (stride, samples) = (self.stride(plane), &self.rec[plane]);
        // without any neighbour all are in the middle of the range
        let mut line = [S::new(1 << (S::DEPTH - 1)); EDGE_LENGTH];
        // from the lowest sample on the left up to the corner and then to the right, in runs of samples that are available together
        let mut known = None;
        let mut take = |run: std::ops::Range<usize>, sample: Option<&dyn Fn(usize) -> S>| {
            if let Some(sample) = sample {
                for index in run.clone() {
                    line[index] = sample(index);
                }
                if known.is_none() {
                    let first = line[run.start];
                    line[..run.start].fill(first);
                }
                known = Some(line[run.end - 1]);
            } else if let Some(last) = known {
                line[run].fill(last);
            }
        };
        let is_done = |x: usize, y: usize| {
            let (x, y) = (x << shift, y << shift);
            x < self.width && y < self.height && self.cell(x, y).done
        };
        for down in (0..2 * side / unit).rev() {
            let top = y + down * unit;
            let start = 2 * side - (down + 1) * unit;
            let on_left = |index: usize| samples[(y + 2 * side - 1 - index) * stride + x - 1];
            take(start..start + unit, (x > 0 && is_done(x - 1, top)).then_some(&on_left));
        }
        let corner = |_| samples[(y - 1) * stride + x - 1];
        take(
            2 * side..2 * side + 1,
            (x > 0 && y > 0 && is_done(x - 1, y - 1)).then_some(&corner),
        );
        for across in 0..2 * side / unit {
            let start = 2 * side + 1 + across * unit;
            let above = |index: usize| samples[(y - 1) * stride + x + index - 2 * side - 1];
            take(
                start..start + unit,
                (y > 0 && is_done(x + across * unit, y - 1)).then_some(&above),
            );
        }
        let plain = Edge { line };
        let style = style_of(is_luma, S::DEPTH);
        let smoothed = (is_luma && side > UNIT).then(|| {
            let mut smoothed = plain.clone();
            smooth(&mut smoothed.line[..=4 * side], side, style);
            smoothed
        });
        Surroundings {
            log2_side,
            plain,
            smoothed,
            style,
        }
    }
}
