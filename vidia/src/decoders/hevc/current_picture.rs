//! Prediction from the decoded part of the same picture, ITU-T H.265 clauses 8.5.3.2.1 and 8.5.3.3.

use crate::decoders::hevc::{
    coding_unit::CodingUnit,
    fault::{Outcome, ensure},
    format::{Format, Sample},
    interpolation::{BlockSize, Source},
    motion::PredictionBlock,
    picture::{Motion, Vector, WorkPlane},
    prediction_unit::Place,
    scratch::PADDED_SIDE,
    slice_decoder::{SliceDecoder, z_order},
};

/// Fractions of a sample in a vector of luma.
const FRACTION: i16 = 3;
/// Luma samples around the source that the interpolation of chroma may need.
const CHROMA_MARGIN: isize = 2;

impl Vector {
    const fn is_whole(self) -> bool {
        (self.x | self.y) & FRACTION == 0
    }

    const fn floor(self) -> Self {
        Self {
            x: self.x & !FRACTION,
            y: self.y & !FRACTION,
        }
    }
}

impl<F: Format> SliceDecoder<'_, F> {
    /// Whether vectors to this reference count whole samples.
    pub fn has_whole_vectors(&self, list: usize, reference: i8) -> bool {
        self.slice.header.has_whole_motion || self.entry(list, reference).is_some_and(|entry| entry.is_current)
    }

    /// Formulas 8-124 and 8-125, for merged motion.
    pub fn round_vectors(&self, motion: &mut Motion) {
        for list in 0..2 {
            if motion.uses(list) && self.has_whole_vectors(list, motion.references[list]) {
                motion.vectors[list] = motion.vectors[list].floor();
            }
        }
    }

    /// Blocks of 8x8 have two references only when that is cheap, as pictures that refer to themselves already need
    /// more memory accesses.
    pub fn limit_references(&self, block: &PredictionBlock, motion: &mut Motion) {
        let is_limited = self.has_two_versions && motion.is_bidirectional() && block.width == 8 && block.height == 8;
        if !is_limited || motion.vectors.iter().any(|vector| vector.is_whole()) {
            return;
        }
        let is_same = motion.vectors[0] == motion.vectors[1] && motion.slots[0] == motion.slots[1];
        if !is_same {
            motion.drop_second();
        }
    }

    /// Makes sure that a block refers only to samples that are already there.
    pub fn check_source(&self, unit: &CodingUnit, block: &PredictionBlock, vector: Vector) -> Outcome<()> {
        let (across, down) = self.slice.sequence.chroma_shifts();
        let margin = |vector: i16, shift: u32| {
            // half a sample of chroma
            if shift > 0 && vector >> 2 & 1 != 0 {
                CHROMA_MARGIN
            } else {
                0
            }
        };
        let (margin_x, margin_y) = (margin(vector.x, across), margin(vector.y, down));
        let x = block.x as isize + isize::from(vector.x >> 2);
        let y = block.y as isize + isize::from(vector.y >> 2);
        let (right, bottom) = (
            x + block.width as isize - 1 + margin_x,
            y + block.height as isize - 1 + margin_y,
        );
        let is_outside_of_unit = right < unit.x as isize || bottom < unit.y as isize;
        ensure(
            is_outside_of_unit
                && self.is_decoded(unit, x - margin_x, y - margin_y)
                && self.is_decoded(unit, right, bottom),
            "HEVC block that refers to samples behind itself",
        )
    }

    /// Clause 6.4.1 for any distance.
    fn is_decoded(&self, unit: &CodingUnit, x: isize, y: isize) -> bool {
        let sequence = self.slice.sequence;
        if x < 0 || y < 0 || x >= sequence.width as isize || y >= sequence.height as isize {
            return false;
        }
        let (x, y) = (x as usize, y as usize);
        let columns = self.slice.layout.columns;
        let own = self.row * columns + self.column;
        let other = (y >> sequence.log2_ctb) * columns + (x >> sequence.log2_ctb);
        if other == own {
            return z_order(x, y) < z_order(unit.x, unit.y);
        }
        let slice = self.work.blocks[other].slice;
        slice > 0
            && self.work.slices[usize::from(slice) - 1].address == self.slice.address as u32
            && self.slice.layout.tile[other] == self.slice.layout.tile[own]
    }
}

/// Copies the source of a block with the margin for its interpolation, as the picture itself is about to be changed.
pub fn gather<'a, S: Sample>(
    plane: &WorkPlane<S>,
    place: &Place,
    size: BlockSize,
    before: usize,
    copied: &'a mut [S],
) -> Source<'a, S> {
    let margin = |fraction: usize| if fraction > 0 { (before, 2 * before + 1) } else { (0, 0) };
    let ((left, more_columns), (top, more_rows)) = (margin(place.fraction.x), margin(place.fraction.y));
    let (width, height) = (size.width + more_columns, size.height + more_rows);
    let (x, y) = (place.x as usize - left, place.y as usize - top);
    let source = plane.samples[y * plane.stride..].chunks(plane.stride);
    for (from, to) in source.zip(copied.chunks_mut(PADDED_SIDE)).take(height) {
        to[..width].copy_from_slice(&from[x..x + width]);
    }
    Source {
        samples: copied,
        start: top * PADDED_SIDE + left,
        stride: PADDED_SIDE,
    }
}
