//! Prediction from other pictures, clause 8.4.2.

use super::{
    references::{Reference, View},
    slice::SliceDecoder,
};
use crate::decoders::{
    common::media::Chroma,
    h264::{
        entropy::Entropy,
        parameters::picture_set::BidirectionalWeights,
        picture::{Motion, Sample, Vector, field_of},
        prediction::{
            interpolation::{self, AROUND, BEFORE, SOURCE, STRIDE},
            weights::{self, Weighting},
        },
        slice_header::{Parity, SliceKind},
    },
};

/// Distance of the rows of a prediction that is averaged with another one.
const OTHER_STRIDE: usize = 16;

/// Memory for predictions, so that it is not cleared for every block.
pub(super) struct Scratch<S> {
    source: Box<[S; SOURCE]>,
    other: Box<[S; OTHER_STRIDE * 16]>,
}

impl<S: Sample> Scratch<S> {
    pub(super) fn new() -> Self {
        Self {
            source: Box::new([S::default(); SOURCE]),
            other: Box::new([S::default(); OTHER_STRIDE * 16]),
        }
    }
}

/// Part of a macroblock in samples of luma.
#[derive(Debug, Clone, Copy)]
pub(super) struct Block {
    pub(super) x: usize,
    pub(super) y: usize,
    pub(super) width: usize,
    pub(super) height: usize,
}

impl Block {
    pub(super) const WHOLE: Self = Self {
        x: 0,
        y: 0,
        width: 16,
        height: 16,
    };
}

/// Copies a row whose samples repeat outside of the picture.
#[cold]
fn copy_outside<S: Sample>(from: &[S], x: i32, to: &mut [S]) {
    let last = from.len() as i32 - 1;
    for (column, to) in to.iter_mut().enumerate() {
        *to = from[(x + column as i32).clamp(0, last) as usize];
    }
}

/// Copies a block of a reference picture into the rows from `skipped` on, for the filters.
fn fetch<S: Sample>(
    view: &View<'_, S>,
    plane: usize,
    (x, y): (i32, i32),
    (width, height): (usize, usize),
    to: &mut [S; SOURCE],
    skipped: usize,
) {
    let to = &mut to.as_chunks_mut::<STRIDE>().0[skipped..];
    let column = usize::try_from(x).unwrap_or(usize::MAX);
    view.each_row(plane, y, height, |row, from| {
        let to = &mut to[row];
        // copies of a fixed length are the fastest ones, whatever lies behind the block
        if let Some(from) = from.get(column..).and_then(|from| from.first_chunk::<STRIDE>()) {
            *to = *from;
        } else {
            copy_outside(from, x, &mut to[..width]);
        }
    });
}

/// Copies a block whose vector points to whole samples.
fn copy<S: Sample, const W: usize>(
    view: &View<'_, S>,
    plane: usize,
    (x, y): (i32, i32),
    height: usize,
    target: &mut [S],
    stride: usize,
) {
    let column = usize::try_from(x).unwrap_or(usize::MAX);
    view.each_row(plane, y, height, |row, from| {
        let Some(to) = target[row * stride..].first_chunk_mut::<W>() else {
            return;
        };
        if let Some(from) = from.get(column..).and_then(|from| from.first_chunk::<W>()) {
            *to = *from;
        } else {
            copy_outside(from, x, to);
        }
    });
}

fn copy_whole<S: Sample>(
    view: &View<'_, S>,
    plane: usize,
    place: (i32, i32),
    (width, height): (usize, usize),
    target: &mut [S],
    stride: usize,
) {
    if let Some(patch) = view.patch(plane, place, (width, height)) {
        return weights::copy(target, stride, patch, (width, height));
    }
    match width {
        16 => copy::<S, 16>(view, plane, place, height, target, stride),
        8 => copy::<S, 8>(view, plane, place, height, target, stride),
        4 => copy::<S, 4>(view, plane, place, height, target, stride),
        _ => copy::<S, 2>(view, plane, place, height, target, stride),
    }
}

/// How the blocks of 4x4 samples of a macroblock move, a bit for each.
struct Alike {
    /// Those that move like the one to the right of them.
    right: u16,
    /// Those that move like the one below.
    below: u16,
}

impl Alike {
    fn new(vectors: &[[Vector; 16]; 2]) -> Self {
        let like = |distance: usize| {
            (0..16 - distance).fold(0, |bits, block| {
                let differences = vectors[0][block].bits() ^ vectors[0][block + distance].bits()
                    | vectors[1][block].bits() ^ vectors[1][block + distance].bits();
                bits | u16::from(differences == 0) << block
            })
        };
        Self {
            right: like(1),
            below: like(4),
        }
    }

    /// Whether the blocks in these two sets move like their neighbours.
    const fn are(&self, right: u16, below: u16) -> bool {
        self.right & right == right && self.below & below == below
    }
}

impl<'a, S: Sample, E: Entropy> SliceDecoder<'a, S, E> {
    /// Predicts the macroblock with the motion that was stored for it.
    pub(super) fn predict_inter(&mut self) {
        for (list, indices) in self.references.into_iter().enumerate() {
            for index in indices {
                if index >= 0 {
                    self.presence = self.presence.max(self.reference(list, index).presence);
                }
            }
        }
        if !self.slice.has_samples {
            return;
        }
        let motion = self.band.motion[self.motion_index()];
        if motion.is_whole {
            return self.predict_block(&motion, Block::WHOLE);
        }
        let alike = Alike::new(&motion.vectors);
        if motion.has_one_reference() {
            if alike.are(0x7777, 0x0f0f) {
                for y in [0, 8] {
                    let height = 8;
                    self.predict_block(
                        &motion,
                        Block {
                            y,
                            height,
                            ..Block::WHOLE
                        },
                    );
                }
                return;
            }
            if alike.are(0x5555, 0x0fff) {
                for x in [0, 8] {
                    let width = 8;
                    self.predict_block(
                        &motion,
                        Block {
                            x,
                            width,
                            ..Block::WHOLE
                        },
                    );
                }
                return;
            }
        }
        for quarter in 0..4 {
            let (x, y) = (quarter % 2 * 8, quarter / 2 * 8);
            let block = Block {
                x,
                y,
                width: 8,
                height: 8,
            };
            let first = y + x / 4;
            let (rows, columns) = (0b1_0001 << first, 0b11 << first);
            if alike.are(rows, columns) {
                self.predict_block(&motion, block);
            } else if alike.are(rows, 0) {
                for y in [y, y + 4] {
                    self.predict_block(&motion, Block { y, height: 4, ..block });
                }
            } else if alike.are(0, columns) {
                for x in [x, x + 4] {
                    self.predict_block(&motion, Block { x, width: 4, ..block });
                }
            } else {
                for part in 0..4 {
                    let block = Block {
                        x: x + part % 2 * 4,
                        y: y + part / 2 * 4,
                        width: 4,
                        height: 4,
                    };
                    self.predict_block(&motion, block);
                }
            }
        }
    }

    fn predict_block(&mut self, motion: &Motion, block: Block) {
        let quarter = block.y / 8 * 2 + block.x / 8;
        let indices = [motion.indices[0][quarter], motion.indices[1][quarter]];
        // apart from `self`, whose samples are written
        let slice = self.slice;
        let sources = [0, 1].map(|list| {
            (indices[list] >= 0).then(|| {
                let reference = slice.references.get(self.view, list, indices[list]);
                let vector = motion.vectors[list][block.y / 4 * 4 + block.x / 4];
                (&reference.view, vector, self.shift_of_chroma(reference))
            })
        });
        let list = usize::from(indices[0] < 0);
        let Some(first) = sources[list] else { return };
        let second = if list == 0 { sources[1] } else { None };
        let is_weighted = self.is_weighted();
        for plane in 0..slice.shape.planes() {
            let shifts = self.shifts(plane);
            let size = (block.width >> shifts.0, block.height >> shifts.1);
            let (start, stride) = self.origin(plane);
            let start = start + (block.y >> shifts.1) * stride + (block.x >> shifts.0);
            let place = |(_, vector, shift_of_chroma): (&View<'a, S>, Vector, i32)| {
                let (x, y) = self.place_of(shifts, block);
                let shift = if shifts.1 > 0 { shift_of_chroma } else { 0 };
                (x + i32::from(vector.x), y + i32::from(vector.y) + shift)
            };
            let places = (place(first), second.map(place));
            let weighting = if is_weighted {
                self.weighting(plane, indices)
            } else {
                None
            };
            let Scratch { source, other } = &mut self.scratch;
            let target = &mut self.band.samples[start..];
            let chroma = slice.shape.chroma;
            let patch = |view: &View<'a, S>, place: (i32, i32)| {
                let (whole, fraction) = parts_of(plane, chroma, place);
                (fraction == (0, 0)).then(|| view.patch(plane, whole, size)).flatten()
            };
            let second = second
                .zip(places.1)
                .map(|((view, ..), place)| (view, place, patch(view, place)));
            let is_plain = weighting.is_none_or(|weighting| weighting.is_plain());
            if is_plain
                && let Some((.., Some(second))) = second
                && let Some(first) = patch(first.0, places.0)
            {
                weights::average_of(target, stride, [first, second], size);
                continue;
            }
            interpolate(
                first.0,
                plane,
                chroma,
                places.0,
                size,
                target,
                stride,
                source,
                slice.largest,
            );
            let Some((view, place, patch)) = second else {
                if let Some(weighting) = weighting.filter(|weighting| !weighting.keeps(list)) {
                    weights::weigh(target, stride, size, &weighting, list, slice.largest);
                }
                continue;
            };
            let other = patch.unwrap_or_else(|| {
                let other = &mut other[..];
                interpolate(
                    view,
                    plane,
                    chroma,
                    place,
                    size,
                    other,
                    OTHER_STRIDE,
                    source,
                    slice.largest,
                );
                (other, OTHER_STRIDE)
            });
            match weighting {
                Some(weighting) if !is_plain => {
                    weights::weigh_both(target, stride, other, size, &weighting, slice.largest);
                }
                _ => weights::average(target, stride, other, size),
            }
        }
    }

    fn is_weighted(&self) -> bool {
        let header = self.slice.header;
        header.weights.is_some()
            || header.kind == SliceKind::B && self.slice.set.bidirectional_weights == BidirectionalWeights::Implicit
    }

    /// Clause 8.4.2.3; `None` where predictions are only averaged.
    fn weighting(&self, plane: usize, indices: [i8; 2]) -> Option<Weighting> {
        let header = self.slice.header;
        if let Some(weights) = &header.weights {
            // both fields of a frame have the weights of the frame
            let halve = u32::from(self.place.is_field);
            let mut weighting = Weighting {
                shift: weights.shifts[usize::from(plane > 0)],
                factors: [0; 2],
                offsets: [0; 2],
            };
            for list in 0..2 {
                if indices[list] >= 0 {
                    let weight = weights.lists[list][indices[list] as usize >> halve][plane];
                    weighting.factors[list] = weight.factor;
                    weighting.offsets[list] = weight.offset;
                }
            }
            return Some(weighting);
        }
        let is_implicit =
            header.kind == SliceKind::B && self.slice.set.bidirectional_weights == BidirectionalWeights::Implicit;
        (is_implicit && indices[0] >= 0 && indices[1] >= 0)
            .then(|| self.slice.references.implicit(self.view, indices[0], indices[1]))
    }

    /// Bits by which chroma has fewer columns and rows.
    pub(super) const fn shifts(&self, plane: usize) -> (u32, u32) {
        if plane == 0 {
            return (0, 0);
        }
        match self.slice.shape.chroma {
            Chroma::Yuv420 => (1, 1),
            Chroma::Yuv422 => (1, 0),
            _ => (0, 0),
        }
    }

    /// Where a block lies, in quarters of a sample or in eighths where the plane has half of them.
    const fn place_of(&self, shifts: (u32, u32), block: Block) -> (i32, i32) {
        let row = if self.place.is_field {
            self.place.y / 2
        } else {
            self.place.y
        };
        let left = (self.place.x * 16 + block.x) >> shifts.0;
        let top = (row * 16 + block.y) >> shifts.1;
        ((left as i32) << (2 + shifts.0), (top as i32) << (2 + shifts.1))
    }

    /// Fields of chroma lie between each other in another way than those of luma, table 8-9.
    fn shift_of_chroma(&self, reference: &Reference<'_, S>) -> i32 {
        const QUARTER_OF_FIELD: i32 = 2;
        let own_field = if self.place.is_field {
            Some(Parity::of(self.place.is_lower()))
        } else {
            self.slice.header.field
        };
        match (own_field, field_of(reference.key)) {
            (Some(Parity::Top), Some(Parity::Bottom)) => -QUARTER_OF_FIELD,
            (Some(Parity::Bottom), Some(Parity::Top)) => QUARTER_OF_FIELD,
            _ => 0,
        }
    }
}

/// Whether the samples of a plane are predicted with the filter of luma.
const fn is_luma(plane: usize, chroma: Chroma) -> bool {
    plane == 0 || matches!(chroma, Chroma::Yuv444)
}

/// Whole samples and the fractions that the filter of the plane counts.
#[inline(always)]
const fn parts_of(plane: usize, chroma: Chroma, (x, y): (i32, i32)) -> ((i32, i32), (usize, usize)) {
    if is_luma(plane, chroma) {
        return ((x >> 2, y >> 2), ((x & 3) as usize, (y & 3) as usize));
    }
    // rows of 4:2:2 are as many as those of luma, so that quarters count twice
    let y = if matches!(chroma, Chroma::Yuv422) { 2 * y } else { y };
    ((x >> 3, y >> 3), ((x & 7) as usize, (y & 7) as usize))
}

fn interpolate<S: Sample>(
    view: &View<'_, S>,
    plane: usize,
    chroma: Chroma,
    place: (i32, i32),
    (width, height): (usize, usize),
    target: &mut [S],
    stride: usize,
    source: &mut [S; SOURCE],
    largest: i32,
) {
    let (whole, fraction) = parts_of(plane, chroma, place);
    if fraction == (0, 0) {
        return copy_whole(view, plane, whole, (width, height), target, stride);
    }
    if is_luma(plane, chroma) {
        let before = BEFORE as i32;
        if fraction.1 == 0 {
            let place = (whole.0 - before, whole.1);
            fetch(view, plane, place, (width + AROUND, height), source, BEFORE);
        } else {
            let place = (whole.0 - before, whole.1 - before);
            fetch(view, plane, place, (width + AROUND, height + AROUND), source, 0);
        }
        let rows = source.as_chunks::<STRIDE>().0;
        interpolation::luma(rows, fraction, target, stride, (width, height), largest);
        return;
    }
    fetch(view, plane, whole, (width + 1, height + 1), source, 0);
    interpolation::chroma(
        source.as_chunks::<STRIDE>().0,
        fraction,
        target,
        stride,
        (width, height),
    );
}
