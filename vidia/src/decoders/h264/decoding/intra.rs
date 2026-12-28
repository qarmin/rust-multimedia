//! Macroblocks that are predicted from the picture they belong to.

use super::{
    canvas::{BLOCKS, Info, Kind},
    neighbours::{Constraint, Usable},
    slice::SliceDecoder,
};
use crate::decoders::{
    common::media::Chroma,
    h264::{
        entropy::Entropy,
        fault::Result,
        picture::{SIDE, Sample},
        prediction::intra::{self, Around, Direction, Edges, Whole, WholeEdges},
        transform::Accumulation,
    },
};

/// The corner, the samples above a macroblock and those above its neighbour that blocks of 8x8 samples look at.
const ABOVE: usize = 1 + SIDE + 8;

/// Blocks of 4x4 samples in the order of decoding, counted row by row.
static ORDER: [u8; 16] = [0, 1, 4, 5, 2, 3, 6, 7, 8, 9, 12, 13, 10, 11, 14, 15];

/// Blocks, row by row, whose upper right neighbour in the same macroblock comes before them.
const HAS_ABOVE_RIGHT: u16 = 0b0101_0111_0101_0000;

const CHROMA_PREDICTIONS: [Whole; 4] = [Whole::Dc, Whole::Horizontal, Whole::Vertical, Whole::Plane];

const fn accumulation(direction: Direction) -> Accumulation {
    match direction {
        Direction::Vertical => Accumulation::Down,
        Direction::Horizontal => Accumulation::Right,
        _ => Accumulation::None,
    }
}

const fn accumulation_of_whole(prediction: Whole) -> Accumulation {
    match prediction {
        Whole::Vertical => Accumulation::Down,
        Whole::Horizontal => Accumulation::Right,
        _ => Accumulation::None,
    }
}

/// What lies around one block of 4x4 samples.
fn around_small(usable: Usable, block: usize) -> Around {
    let (x, y) = (block % BLOCKS, block / BLOCKS);
    Around {
        left: x > 0 || usable.left[y],
        above: y > 0 || usable.above,
        above_right: match (x, y) {
            (0..3, 0) => usable.above,
            (_, 0) => usable.above_right,
            _ => HAS_ABOVE_RIGHT >> block & 1 != 0,
        },
        corner: match (x, y) {
            (0, 0) => usable.corner,
            (_, 0) => usable.above,
            (0, _) => usable.left[y - 1],
            _ => true,
        },
    }
}

/// What lies around one block of 8x8 samples.
fn around_large(usable: Usable, quarter: usize) -> Around {
    let (x, y) = (quarter % 2, quarter / 2);
    Around {
        left: x > 0 || usable.left[2 * y] && usable.left[2 * y + 1],
        above: y > 0 || usable.above,
        above_right: match quarter {
            0 => usable.above,
            1 => usable.above_right,
            _ => quarter == 2,
        },
        corner: match quarter {
            0 => usable.corner,
            1 => usable.above,
            2 => usable.left[1],
            _ => true,
        },
    }
}

fn direction_of(info: &Info, block: usize) -> Direction {
    Direction::ALL[usize::from(info.modes[block]) % Direction::ALL.len()]
}

/// The block of 4x4 samples in which a quarter begins.
const fn first_of(quarter: usize) -> usize {
    quarter / 2 * 2 * BLOCKS + quarter % 2 * 2
}

const fn chroma_prediction(info: &Info) -> Whole {
    CHROMA_PREDICTIONS[info.chroma_mode as usize % CHROMA_PREDICTIONS.len()]
}

/// Whether every prediction of the macroblock finds the samples that it needs.
fn is_possible(info: &Info, whole: Option<Whole>, usable: Usable) -> bool {
    let has_edges = |prediction: Whole| prediction.check(usable.left, usable.above, usable.corner).is_ok();
    let luma = match (whole, info.kind) {
        (Some(prediction), _) => has_edges(prediction),
        (None, Kind::IntraLarge) => (0..4).all(|quarter| {
            let around = around_large(usable, quarter);
            direction_of(info, first_of(quarter)).check(around).is_ok()
        }),
        _ => (0..16).all(|block| direction_of(info, block).check(around_small(usable, block)).is_ok()),
    };
    luma && has_edges(chroma_prediction(info))
}

impl<S: Sample, E: Entropy> SliceDecoder<'_, S, E> {
    /// Clauses 8.3.1.1 and 8.3.2.1.
    pub(super) fn read_modes(&mut self, info: &mut Info) -> Result<()> {
        const DC: u8 = super::canvas::INTRA_DC;
        /// Stands for a macroblock that makes the prediction the mean.
        const NONE: u8 = u8::MAX;
        const COLUMNS: usize = BLOCKS + 1;
        let is_constrained = self.slice.set.constrained_intra;
        let mode_of = |index: usize, block: usize| {
            let other = &self.canvas.infos[index];
            match other.kind {
                Kind::Absent => NONE,
                kind if is_constrained && !kind.is_intra() => NONE,
                _ => other.modes[block],
            }
        };
        let mut grid = [NONE; COLUMNS * COLUMNS];
        for column in 0..BLOCKS {
            grid[column + 1] = mode_of(self.near.above, 3 * BLOCKS + column);
        }
        for (row, side) in self.near.left.into_iter().enumerate() {
            grid[(row + 1) * COLUMNS] = mode_of(side.macroblock, side.row * BLOCKS + 3);
        }
        let size = if info.kind == Kind::IntraLarge { 2 } else { 1 };
        for &block in ORDER.iter().step_by(size * size) {
            let (x, y) = (usize::from(block) % BLOCKS, usize::from(block) / BLOCKS);
            let here = (y + 1) * COLUMNS + x + 1;
            let (left, above) = (grid[here - 1], grid[here - COLUMNS]);
            let predicted = if left == NONE || above == NONE {
                DC
            } else {
                left.min(above)
            };
            let mode = match self.entropy.intra_mode() {
                None => predicted,
                Some(rest) => rest + u8::from(rest >= predicted),
            };
            for row in 0..size {
                grid[here + row * COLUMNS..][..size].fill(mode);
            }
        }
        for row in 0..BLOCKS {
            info.modes[row * BLOCKS..][..BLOCKS].copy_from_slice(&grid[(row + 1) * COLUMNS + 1..][..BLOCKS]);
        }
        self.entropy.check()
    }

    /// What the macroblock may be predicted from.
    fn usable_for(&mut self, info: &Info, whole: Option<Whole>) -> Usable {
        let follows_x264 = self.slice.follows_x264 || self.canvas.deviates_like_x264;
        let constraint = match (self.slice.set.constrained_intra, follows_x264) {
            (false, _) => Constraint::None,
            (true, false) => Constraint::Standard,
            (true, true) => Constraint::LikeX264,
        };
        let find = |constraint: Constraint| {
            Usable::find(
                &self.canvas.infos,
                &self.near,
                &self.place,
                self.slice.shape.width,
                constraint,
                info.kind,
            )
        };
        let usable = find(constraint);
        if constraint != Constraint::Standard || !self.place.is_paired || is_possible(info, whole, usable) {
            return usable;
        }
        // parts that were cut out of a stream of x264 have lost the note that names it
        let other = find(Constraint::LikeX264);
        if !is_possible(info, whole, other) {
            return usable;
        }
        self.canvas.deviates_like_x264 = true;
        other
    }

    /// Predicts the macroblock and adds the residual, block by block where one needs the other.
    pub(super) fn predict_intra(&mut self, info: &Info, whole: Option<Whole>) -> Result<()> {
        let usable = self.usable_for(info, whole);
        let luma_planes = match self.slice.shape.chroma {
            Chroma::Yuv444 => 3,
            _ => 1,
        };
        for plane in 0..luma_planes {
            let above = self.load_above(plane, usable);
            match (whole, info.kind) {
                (Some(prediction), _) => {
                    self.predict_plane(plane, &above, usable, prediction)?;
                    let accumulation = accumulation_of_whole(prediction);
                    if self.bypasses_transform && accumulation != Accumulation::None {
                        self.add_accumulated(plane, accumulation);
                    } else {
                        (0..16).for_each(|block| self.add_small(plane, block, Accumulation::None));
                    }
                }
                (None, Kind::IntraLarge) => self.predict_large(plane, info, &above, usable)?,
                _ => self.predict_small(plane, info, &above, usable)?,
            }
        }
        for plane in luma_planes..self.slice.shape.planes() {
            let above = self.load_above(plane, usable);
            let prediction = chroma_prediction(info);
            self.predict_plane(plane, &above, usable, prediction)?;
            if self.is_requantised(info.kind) {
                self.requantise_plane(plane);
            } else {
                self.add_chroma(plane, accumulation_of_whole(prediction));
            }
        }
        Ok(())
    }

    /// The row above the macroblock as it was before the deblocking filter.
    fn load_above(&self, plane: usize, usable: Usable) -> [S; ABOVE] {
        let mut samples = [S::default(); ABOVE];
        if !self.slice.has_samples {
            return samples;
        }
        let shape = &self.slice.shape;
        let stride = shape.stride(plane);
        let (width, height) = shape.block(plane);
        let row = if self.place.is_lower() && !self.place.is_field {
            let start = shape.plane_start(plane) + (height - 1) * stride;
            &self.band.samples[start..start + stride]
        } else {
            let Some(band) = self.band_index.checked_sub(1) else {
                return samples;
            };
            let rows = shape.band_height;
            // fields go on with the last row of their parity
            let last = if self.place.is_field && !self.place.is_lower() {
                0
            } else {
                rows - 1
            };
            let start = (band * rows + last) * stride;
            &self.canvas.bottoms[plane][start..start + stride]
        };
        let x = self.place.x * width;
        if usable.corner {
            samples[0] = row[x - 1];
        }
        let end = (x + width + if usable.above_right { SIDE / 2 } else { 0 }).min(stride);
        samples[1..=end - x].copy_from_slice(&row[x..end]);
        samples
    }

    fn predict_plane(&mut self, plane: usize, above: &[S; ABOVE], usable: Usable, prediction: Whole) -> Result<()> {
        if !self.slice.has_samples {
            return prediction.check(usable.left, usable.above, usable.corner);
        }
        let (width, height) = self.slice.shape.block(plane);
        let (start, stride) = self.origin(plane);
        let mut left = [S::default(); SIDE];
        if self.place.x > 0 {
            for (row, sample) in left[..height].iter_mut().enumerate() {
                *sample = self.band.samples[start + row * stride - 1];
            }
        }
        let edges = WholeEdges {
            above: &above[..=width],
            left: &left[..height],
            has_left: usable.left,
            has_above: usable.above,
            has_corner: usable.corner,
        };
        let bit_depth = self.slice.shape.bit_depth;
        let target = &mut self.band.samples[start..];
        if prediction == Whole::Dc && width < SIDE {
            intra::predict_chroma_dc(&edges, bit_depth, target, stride);
            return Ok(());
        }
        intra::predict_whole(&edges, prediction, bit_depth, target, stride)
    }

    fn predict_small(&mut self, plane: usize, info: &Info, above: &[S; ABOVE], usable: Usable) -> Result<()> {
        let is_requantised = self.is_requantised(info.kind);
        for &block in &ORDER {
            let block = usize::from(block);
            let (x, y) = (block % BLOCKS, block / BLOCKS);
            let around = around_small(usable, block);
            let direction = direction_of(info, block);
            self.predict_square::<4>(plane, (x * 4, y * 4), around, above, direction, false)?;
            if is_requantised {
                self.requantise_small(plane, block);
            } else {
                self.add_small(plane, block, accumulation(direction));
            }
        }
        Ok(())
    }

    fn predict_large(&mut self, plane: usize, info: &Info, above: &[S; ABOVE], usable: Usable) -> Result<()> {
        for quarter in 0..4 {
            let (x, y) = (quarter % 2, quarter / 2);
            let around = around_large(usable, quarter);
            let direction = direction_of(info, first_of(quarter));
            let accumulation = accumulation(direction);
            // old versions of x264 leave the filter out where residuals add up
            let is_plain =
                self.slice.follows_old_encoder && self.bypasses_transform && accumulation != Accumulation::None;
            self.predict_square::<8>(plane, (x * 8, y * 8), around, above, direction, !is_plain)?;
            self.add_large(plane, quarter, accumulation);
        }
        Ok(())
    }

    #[inline(always)]
    fn predict_square<const N: usize>(
        &mut self,
        plane: usize,
        (x, y): (usize, usize),
        around: Around,
        above: &[S; ABOVE],
        direction: Direction,
        is_filtered: bool,
    ) -> Result<()> {
        if !self.slice.has_samples {
            return direction.check(around);
        }
        let (start, stride) = self.origin(plane);
        let start = start + y * stride + x;
        let samples = &self.band.samples;
        let left = |row: usize| samples[start + row * stride - 1];
        let edges = if y == 0 {
            Edges::<S::Coefficient, N>::new(around, &above[x..], left)
        } else {
            // the corner may lie in front of the first sample, but not when it is used
            let first = start - stride;
            let mut row = [S::default(); 2 * SIDE / 2 + 1];
            if around.corner {
                row[0] = samples[first - 1];
            }
            let count = if around.above_right { 2 * N } else { N };
            row[1..=count].copy_from_slice(&samples[first..first + count]);
            Edges::new(around, &row, left)
        };
        let edges = if is_filtered { edges.filtered() } else { edges };
        edges.predict(
            direction,
            self.slice.shape.bit_depth,
            &mut self.band.samples[start..],
            stride,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The upper macroblock of the pair to the left may be used, the lower one not, both by quarters of the edge.
    #[test]
    fn half_an_edge_is_not_enough_for_every_prediction() {
        const VERTICAL: u8 = 0;
        const HORIZONTAL: u8 = 1;
        const HORIZONTAL_CHROMA: u8 = 1;
        let half = Usable {
            left: [true, true, false, false],
            above: true,
            ..Usable::default()
        };
        let whole = Usable {
            left: [true; 4],
            ..half
        };
        let of = |kind: Kind, mode: u8, chroma_mode: u8| Info {
            kind,
            chroma_mode,
            modes: [mode; 16],
            ..Info::ABSENT
        };
        for kind in [Kind::IntraSmall, Kind::IntraLarge] {
            assert!(is_possible(&of(kind, VERTICAL, 0), None, half));
            assert!(!is_possible(&of(kind, HORIZONTAL, 0), None, half));
            assert!(is_possible(&of(kind, HORIZONTAL, 0), None, whole));
        }
        let info = of(Kind::IntraWhole, 0, 0);
        assert!(is_possible(&info, Some(Whole::Dc), half));
        assert!(!is_possible(&info, Some(Whole::Horizontal), half));
        let info = of(Kind::IntraWhole, 0, HORIZONTAL_CHROMA);
        assert!(!is_possible(&info, Some(Whole::Dc), half));
        assert!(is_possible(&info, Some(Whole::Dc), whole));
    }
}
