//! Collecting the samples around a block for intra prediction, ITU-T H.265 clauses 8.4.4.2.1 and 8.4.4.2.2.

use crate::decoders::hevc::{
    format::{Format, Sample},
    slice_decoder::SliceDecoder,
};

/// Samples of luma that are available together.
const UNIT: usize = 4;

impl<F: Format> SliceDecoder<'_, F> {
    /// Fills the edge of a square block at a position in samples of its plane.
    pub fn gather_edge(&mut self, plane: usize, x: usize, y: usize, side: usize) {
        let size = self.work.planes[plane].size;
        let (luma_x, luma_y) = (x << size.across, y << size.down);
        let (step_x, step_y) = (UNIT >> size.across, UNIT >> size.down);
        let corner = 2 * side;
        let mut known = Known::new();

        // from the lowest unit on the left up to the corner
        let has_left = x > 0 && self.is_available(luma_x, luma_y, luma_x as isize - 1, luma_y as isize);
        let below = if has_left {
            self.units_below(luma_x, luma_y, (side << size.down) / UNIT)
        } else {
            0
        };
        let left_count = if has_left { side + below * step_y } else { 0 };
        known.add(corner - left_count, false);
        {
            let work = &*self.work;
            let samples = &work.planes[plane];
            for (index, sample) in self.scratch.edge.line[corner - left_count..corner]
                .iter_mut()
                .rev()
                .enumerate()
            {
                *sample = samples.samples[(y + index) * samples.stride + x - 1];
            }
        }
        self.add_column(&mut known, luma_x, luma_y, left_count / step_y, step_y);

        let has_corner = x > 0 && y > 0 && self.is_available(luma_x, luma_y, luma_x as isize - 1, luma_y as isize - 1);
        let has_above = y > 0 && self.is_available(luma_x, luma_y, luma_x as isize, luma_y as isize - 1);
        // a slice can begin between the tree block above and the one to its right
        let right = if y > 0 {
            self.units_to_the_right(luma_x, luma_y, (side << size.across) / UNIT)
        } else {
            0
        };
        let right_count = right * step_x;
        if has_corner || has_above || right > 0 {
            let work = &*self.work;
            let stride = work.planes[plane].stride;
            // the filters have already changed the row above the tree block
            let is_first_row = luma_y & ((1 << self.slice.sequence.log2_ctb) - 1) == 0;
            let above = if is_first_row {
                &work.last_rows[plane][(self.row - 1) * stride..]
            } else {
                &work.planes[plane].samples[(y - 1) * stride..]
            };
            if has_corner {
                self.scratch.edge.line[corner] = above[x - 1];
            }
            let start = if has_above { 0 } else { side };
            let end = side + right_count;
            self.scratch.edge.line[corner + 1..][start..end].copy_from_slice(&above[x + start..x + end]);
        }
        known.add(
            1,
            has_corner && self.may_predict_from(luma_x.wrapping_sub(1), luma_y.wrapping_sub(1)),
        );
        if has_above {
            self.add_row(&mut known, luma_x, luma_y, side / step_x, step_x);
        } else {
            known.add(side, false);
        }
        self.add_row(&mut known, luma_x + (side << size.across), luma_y, right, step_x);
        known.add(side - right_count, false);

        let depth = self.slice.sequence.depths[usize::from(plane > 0)];
        known.complete(&mut self.scratch.edge.line, F::Sample::new(1 << (depth - 1)));
    }

    /// Available units next to the lower left corner of a block, at most `count`.
    fn units_below(&self, x: usize, y: usize, count: usize) -> usize {
        let start = y + count * UNIT;
        (0..count)
            .find(|index| !self.is_available(x, y, x as isize - 1, (start + index * UNIT) as isize))
            .unwrap_or(count)
    }

    fn units_to_the_right(&self, x: usize, y: usize, count: usize) -> usize {
        let start = x + count * UNIT;
        (0..count)
            .find(|index| !self.is_available(x, y, (start + index * UNIT) as isize, y as isize - 1))
            .unwrap_or(count)
    }

    /// Whether constrained prediction allows the samples of a unit.
    fn may_predict_from(&self, x: usize, y: usize) -> bool {
        !self.slice.set.is_intra_constrained || self.work.motion[self.work.unit_at(x, y)].is_intra()
    }

    fn add_column(&self, known: &mut Known, x: usize, y: usize, units: usize, step: usize) {
        if self.slice.set.is_intra_constrained {
            for unit in (0..units).rev() {
                known.add(step, self.may_predict_from(x - 1, y + unit * UNIT));
            }
        } else {
            known.add(units * step, true);
        }
    }

    fn add_row(&self, known: &mut Known, x: usize, y: usize, units: usize, step: usize) {
        if self.slice.set.is_intra_constrained {
            for unit in 0..units {
                known.add(step, self.may_predict_from(x + unit * UNIT, y - 1));
            }
        } else {
            known.add(units * step, true);
        }
    }
}

/// Which samples of an edge can be used, as lengths of runs that are alternately missing and there.
struct Known {
    runs: [u8; Self::MOST],
    /// Index of the last run. Even ones are missing.
    last: usize,
}

impl Known {
    /// Every unit of 4 luma samples on both sides, the corner and the parts outside.
    const MOST: usize = 2 * 32 + 4;

    const fn new() -> Self {
        Self {
            runs: [0; Self::MOST],
            last: 0,
        }
    }

    fn add(&mut self, count: usize, is_there: bool) {
        if count == 0 {
            return;
        }
        if (self.last % 2 == 1) != is_there {
            self.last += 1;
        }
        self.runs[self.last] += count as u8;
    }

    /// Replaces missing samples by the last one before them, those at the start by the first one that is there.
    fn complete<S: Sample>(&self, line: &mut [S], neutral: S) {
        let runs = &self.runs[..=self.last];
        let first = usize::from(runs[0]);
        if self.last == 0 {
            line[..first].fill(neutral);
            return;
        }
        let value = line[first];
        line[..first].fill(value);
        let mut end = first;
        for pair in runs[1..].chunks(2) {
            end += usize::from(pair[0]);
            if let Some(&missing) = pair.get(1) {
                let value = line[end - 1];
                line[end..][..usize::from(missing)].fill(value);
                end += usize::from(missing);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_samples_repeat_known_ones() {
        let mut known = Known::new();
        known.add(2, false);
        known.add(2, true);
        known.add(1, false);
        known.add(1, false);
        known.add(3, true);
        known.add(1, false);
        let mut line = [0_u8, 0, 3, 4, 0, 0, 7, 8, 9, 0];
        known.complete(&mut line, 128);
        assert_eq!(line, [3, 3, 3, 4, 4, 4, 7, 8, 9, 9]);
        let mut known = Known::new();
        known.add(4, false);
        known.complete(&mut line[..4], 128);
        assert_eq!(line[..4], [128; 4]);
    }
}
