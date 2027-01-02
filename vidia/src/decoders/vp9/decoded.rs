//! What the tiles of a frame are decoded into.

use std::ops::Range;

use super::{
    adaptation::Counts,
    block::BlockInfo,
    header::{Format, Size},
    picture::{Planes, Sample, new_planes, subsampling},
};

/// What tiles write to.
#[derive(Clone)]
pub(super) struct Decoded<S: Sample> {
    pub(super) planes: Planes<S>,
    pub(super) blocks: Vec<BlockInfo>,
    pub(super) segments: Vec<u8>,
    pub(super) counts: Box<Counts>,
    /// See [`Knowledge`](super::knowledge::Knowledge).
    pub(super) known: Vec<bool>,
}

impl<S: Sample> Decoded<S> {
    pub(super) fn new(size: Size, format: &Format, segments: Vec<u8>, has_samples: bool) -> Self {
        Self {
            planes: new_planes(size, format, has_samples),
            blocks: vec![BlockInfo::default(); segments.len()],
            segments,
            counts: Box::default(),
            known: Vec::new(),
        }
    }

    pub(super) fn fits(&self, other: &Self) -> bool {
        let sizes = |decoded: &Self| {
            decoded
                .planes
                .each_ref()
                .map(|plane| (plane.samples.len(), plane.stride))
        };
        sizes(self) == sizes(other) && self.blocks.len() == other.blocks.len()
    }

    /// Makes some columns of 8x8 units as good as new. The others are neither read nor taken over.
    pub(super) fn reset(&mut self, range: &Range<usize>, columns: usize, format: &Format, segments: &[u8]) {
        for (index, plane) in self.planes.iter_mut().enumerate() {
            let range = sample_range(range, format, index);
            for row in plane.samples.chunks_exact_mut(plane.stride) {
                row[range.clone()].fill(S::default());
            }
        }
        for row in self.blocks.chunks_exact_mut(columns) {
            row[range.clone()].fill(BlockInfo::default());
        }
        copy_columns(&mut self.segments, segments, columns, range.clone());
        *self.counts = Counts::default();
    }

    /// Takes over columns of 8x8 units from a part in which only they were decoded.
    pub(super) fn take_columns(&mut self, part: &Self, range: Range<usize>, columns: usize, format: &Format) {
        for (index, (to, from)) in self.planes.iter_mut().zip(&part.planes).enumerate() {
            copy_columns(
                &mut to.samples,
                &from.samples,
                from.stride,
                sample_range(&range, format, index),
            );
        }
        copy_columns(&mut self.blocks, &part.blocks, columns, range.clone());
        copy_columns(&mut self.segments, &part.segments, columns, range);
        self.counts.add_all(&part.counts);
    }
}

fn copy_columns<T: Copy>(to: &mut [T], from: &[T], stride: usize, range: Range<usize>) {
    for (to, from) in to.chunks_exact_mut(stride).zip(from.chunks_exact(stride)) {
        to[range.clone()].copy_from_slice(&from[range.clone()]);
    }
}

/// Samples of a plane in columns of 8x8 units. The last one may be half in chroma.
const fn sample_range(columns: &Range<usize>, format: &Format, plane: usize) -> Range<usize> {
    let [shift, _] = subsampling(format, plane);
    (columns.start * 8) >> shift..(columns.end * 8 + shift) >> shift
}
