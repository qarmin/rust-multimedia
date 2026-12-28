//! Which edges of a frame the loop filter smooths and how much, VP9 bitstream specification, section 8.8.

#![expect(
    clippy::inline_always,
    reason = "the steps only become vector instructions when they end up in one loop"
)]

use std::{
    ops::Range,
    sync::mpsc::{Receiver, Sender, channel},
};

use super::{
    block::{BlockInfo, BlockSize, Mode, Reference, SUPERBLOCK, TransformSize},
    filter::{Between, MAX_LEVEL, PIECES, Piece, REACH, Strength},
    header::LoopFilter,
    picture::{Area, LANES, PlaneBuffer, Planes, Sample},
    segmentation::{SEGMENTS, Segmentation},
};
use crate::decoders::common::{interrupt, parallel};

/// What the filter needs to know about an 8x8 unit, by luma and chroma where it differs.
#[derive(Clone, Copy, Default)]
struct Unit {
    level: u8,
    transforms: [TransformSize; 2],
    /// By luma or chroma and direction: a bit for each multiple of 4 samples in a superblock where the unit would have
    /// an edge if it was there.
    edges: [[u16; 2]; 2],
}

impl Unit {
    fn new(size: BlockSize, transform: TransformSize, has_residual: bool, subsampling: [usize; 2]) -> Self {
        let transforms = [transform, size.chroma_transform(transform, subsampling)];
        let edges = |plane: usize, direction: usize| {
            let subsampling = if plane == 0 { 0 } else { subsampling[direction] };
            // chroma has nothing smaller than 8x8 samples of luma on each side
            let size = if subsampling == 1 {
                size.max(BlockSize::B16x16)
            } else {
                size
            };
            let side = if direction == 0 { size.columns() } else { size.rows() };
            let distance = if has_residual {
                transforms[plane].units()
            } else {
                (2 * side) >> subsampling
            };
            (0..2 * SUPERBLOCK)
                .step_by(distance)
                .fold(0, |edges, edge| edges | 1 << edge)
        };
        Self {
            level: 0,
            transforms,
            edges: [[edges(0, 0), edges(0, 1)], [edges(1, 0), edges(1, 1)]],
        }
    }

    #[inline(always)]
    const fn has_edge(&self, plane: usize, between: Between, edge: usize) -> bool {
        self.edges[plane][between as usize] >> edge & 1 != 0
    }
}

/// Units of all kinds of blocks, by size, transform and whether there may be a residual.
struct Kinds([[[Unit; 2]; TransformSize::ALL.len()]; BlockSize::COUNT]);

impl Kinds {
    fn new(subsampling: [usize; 2]) -> Self {
        Self(BlockSize::ALL.map(|size| {
            TransformSize::ALL.map(|transform| [false, true].map(|has| Unit::new(size, transform, has, subsampling)))
        }))
    }

    /// Nothing is filtered in front of a unit of level zero.
    fn unit(&self, block: &BlockInfo, level: u8) -> Unit {
        if level == 0 {
            return Unit::default();
        }
        let has_residual = !block.is_inter() || !block.skip;
        let kind = self.0[block.size as usize][block.transform as usize][usize::from(has_residual)];
        Unit { level, ..kind }
    }
}

/// Everything the filter knows about a frame.
pub(super) struct FrameFilter {
    /// In 8x8 units.
    columns: usize,
    rows: usize,
    units: Vec<Unit>,
    subsampling: [usize; 2],
    bit_depth: u8,
    strengths: [Strength; MAX_LEVEL as usize + 1],
}

/// By segment, reference and whether the block moves.
pub(super) fn levels(filter: &LoopFilter, segmentation: &Segmentation) -> [[[u8; 2]; Reference::COUNT]; SEGMENTS] {
    let shift = filter.level >> 5;
    std::array::from_fn(|segment| {
        let level = segmentation.filter_level(segment as u8, filter.level);
        Reference::ALL.map(|reference| {
            [0, 1].map(|moves| {
                let delta = |delta: i8| i32::from(delta) << shift;
                let level = match reference {
                    _ if !filter.uses_deltas => level,
                    Reference::None => level + delta(filter.reference_deltas[0]),
                    _ => level + delta(filter.reference_deltas[reference as usize]) + delta(filter.mode_deltas[moves]),
                };
                level.clamp(0, MAX_LEVEL) as u8
            })
        })
    })
}

impl FrameFilter {
    pub(super) fn new(
        filter: &LoopFilter,
        segmentation: &Segmentation,
        blocks: &[BlockInfo],
        columns: usize,
        subsampling: [usize; 2],
        bit_depth: u8,
    ) -> Self {
        let levels = levels(filter, segmentation);
        let kinds = Kinds::new(subsampling);
        let unit = |block: &BlockInfo| {
            let moves = matches!(block.mode, Mode::Nearest | Mode::Near | Mode::New);
            let level = levels[usize::from(block.segment)][block.references[0] as usize][usize::from(moves)];
            kinds.unit(block, level)
        };
        Self {
            columns,
            rows: blocks.len() / columns,
            units: blocks.iter().map(unit).collect(),
            subsampling,
            bit_depth,
            strengths: std::array::from_fn(|level| Strength::new(level as i16, filter.sharpness, bit_depth)),
        }
    }

    pub(super) fn filter<S: Sample>(&self, planes: &mut Planes<S>, threads: usize) {
        if threads > 1 && self.rows > SUPERBLOCK {
            self.filter_bands(planes, threads);
            return;
        }
        for (index, plane) in planes.iter_mut().enumerate() {
            S::filter_plane(self, plane, index > 0);
        }
    }

    /// Filters a plane, which does not depend on the others.
    #[inline(always)]
    pub(super) fn run<S: Sample>(&self, plane: &mut PlaneBuffer<S>, is_chroma: bool) {
        let mut area = Area {
            samples: &mut plane.samples,
            stride: plane.stride,
            first_row: 0,
        };
        for row in (0..self.rows).step_by(SUPERBLOCK) {
            if interrupt::requested() {
                return;
            }
            for column in (0..self.columns).step_by(SUPERBLOCK) {
                self.filter_between_columns(&mut area, is_chroma, [column, row]);
                self.filter_between_rows(&mut area, is_chroma, [column, row], 0..2 * SUPERBLOCK);
            }
        }
    }

    /// Filters rows of superblocks side by side, each a bit behind the one above it.
    fn filter_bands<S: Sample>(&self, planes: &mut Planes<S>, threads: usize) {
        let mut bands = Vec::new();
        for (index, plane) in planes.iter_mut().enumerate() {
            let is_chroma = index > 0;
            let height = (8 * SUPERBLOCK) >> self.plane_subsampling(is_chroma)[1];
            let mut above = None;
            for (row, samples) in plane.samples.chunks_exact_mut(height * plane.stride).enumerate() {
                let (sender, receiver) = channel();
                bands.push(Band {
                    is_chroma,
                    row: row * SUPERBLOCK,
                    samples,
                    stride: plane.stride,
                    above: above.replace(receiver),
                    below: sender,
                });
            }
        }
        let mut above = parallel::map(threads, bands, |band| S::filter_band(self, band)).into_iter();
        for (index, plane) in planes.iter_mut().enumerate() {
            let height = (8 * SUPERBLOCK) >> self.plane_subsampling(index > 0)[1];
            for row in 0..plane.samples.len() / (height * plane.stride) {
                let Some(samples) = above.next() else { return };
                if row > 0 {
                    let end = row * height * plane.stride;
                    plane.samples[end - samples.len()..end].copy_from_slice(&samples);
                }
            }
        }
    }

    /// Filters a row of superblocks. The rows above it come from the band there as soon as that does not change them
    /// any more, and are returned as they are after the filter of the edge between the two. A band that is told to stop
    /// ends those below it too, because nothing more comes from it.
    #[inline(always)]
    pub(super) fn run_band<S: Sample>(&self, band: Band<'_, S>) -> Vec<S> {
        let Band {
            is_chroma,
            row,
            samples,
            stride,
            above,
            below,
        } = band;
        let [x_shift, y_shift] = self.plane_subsampling(is_chroma);
        let first_row = (8 * row) >> y_shift;
        let width = (8 * SUPERBLOCK) >> x_shift;
        let bottom = samples.len() - REACH * stride;
        // around the upper edge
        let mut around = vec![S::default(); 2 * REACH * stride];
        for column in (0..self.columns).step_by(SUPERBLOCK) {
            if interrupt::requested() {
                return Vec::new();
            }
            let x = (8 * column) >> x_shift;
            let mut area = Area {
                samples: &mut *samples,
                stride,
                first_row,
            };
            self.filter_between_columns(&mut area, is_chroma, [column, row]);
            if x > 0 {
                // nobody waits below the last band
                let _ = below.send(copied(&samples[bottom..], stride, x - width..x));
            }
            if let Some(above) = &above {
                let Ok(rows) = above.recv() else {
                    return Vec::new();
                };
                for (to, from) in around.chunks_exact_mut(stride).zip(rows.chunks_exact(width)) {
                    to[x..x + width].copy_from_slice(from);
                }
                let own = samples.chunks_exact_mut(stride).take(REACH);
                for (to, from) in around[REACH * stride..].chunks_exact_mut(stride).zip(own) {
                    to[x..x + width].copy_from_slice(&from[x..x + width]);
                }
                let mut area = Area {
                    samples: &mut around,
                    stride,
                    first_row: first_row - REACH,
                };
                self.filter_between_rows(&mut area, is_chroma, [column, row], 0..1);
                let own = samples.chunks_exact_mut(stride).take(REACH);
                for (from, to) in around[REACH * stride..].chunks_exact(stride).zip(own) {
                    to[x..x + width].copy_from_slice(&from[x..x + width]);
                }
            }
            let mut area = Area {
                samples: &mut *samples,
                stride,
                first_row,
            };
            self.filter_between_rows(&mut area, is_chroma, [column, row], 1..2 * SUPERBLOCK);
        }
        let _ = below.send(copied(&samples[bottom..], stride, stride - width..stride));
        around.truncate(REACH * stride);
        around
    }

    const fn plane_subsampling(&self, is_chroma: bool) -> [usize; 2] {
        if is_chroma { self.subsampling } else { [0, 0] }
    }

    /// The filter of an edge of this unit in front of the sample at `position`.
    #[inline(always)]
    fn piece(&self, unit: &Unit, is_chroma: bool, position: usize, edge: usize, is_last: bool) -> Piece {
        Piece {
            position,
            size: filter_size(unit.transforms[usize::from(is_chroma)], edge, is_last),
            strength: self.strengths[usize::from(unit.level) % self.strengths.len()],
        }
    }

    #[inline(always)]
    fn filter_between_columns<S: Sample>(&self, plane: &mut Area<'_, S>, is_chroma: bool, start: [usize; 2]) {
        let [x_shift, y_shift] = self.plane_subsampling(is_chroma);
        let end = self.rows.min(start[1] + SUPERBLOCK);
        let columns = start[0]..self.columns.min(start[0] + SUPERBLOCK);
        // the second edge of the last chroma unit may already lie outside
        let count = (2 * columns.len()).div_ceil(1 << x_shift);
        for first_row in (start[1]..end).step_by(PIECES << y_shift) {
            let rows: [&[Unit]; PIECES] = std::array::from_fn(|index| {
                let row = first_row + (index << y_shift);
                if row < end {
                    &self.units[row * self.columns..][columns.clone()]
                } else {
                    &[]
                }
            });
            for edge in 0..count {
                let column = (edge / 2) << x_shift;
                let x = ((start[0] * 8) >> x_shift) + 4 * edge;
                let is_last = x_shift == 1 && (x << x_shift) / 8 == self.columns - 1;
                let mut pieces = Pieces::new();
                for (index, row) in rows.iter().enumerate() {
                    let Some(unit) = row.get(column) else { break };
                    if x > 0 && unit.has_edge(usize::from(is_chroma), Between::Columns, edge) {
                        let row = ((first_row * 8) >> y_shift) + index * LANES - plane.first_row;
                        pieces.push(self.piece(unit, is_chroma, row * plane.stride + x, edge, is_last));
                    }
                }
                pieces.filter(plane, Between::Columns, self.bit_depth);
            }
        }
    }

    #[inline(always)]
    fn filter_between_rows<S: Sample>(
        &self,
        plane: &mut Area<'_, S>,
        is_chroma: bool,
        start: [usize; 2],
        edges: Range<usize>,
    ) {
        let [x_shift, y_shift] = self.plane_subsampling(is_chroma);
        let columns = start[0]..self.columns.min(start[0] + SUPERBLOCK);
        for edge in edges.start..edges.end.min((2 * SUPERBLOCK) >> y_shift) {
            let y = ((start[1] * 8) >> y_shift) + 4 * edge;
            if y == 0 {
                continue;
            }
            let luma_row = (y << y_shift) / 8;
            if luma_row >= self.rows {
                break;
            }
            let is_last = y_shift == 1 && luma_row == self.rows - 1;
            let units = &self.units[(luma_row >> y_shift << y_shift) * self.columns..][columns.clone()];
            let first = (y - plane.first_row) * plane.stride + ((start[0] * 8) >> x_shift);
            let mut pieces = Pieces::new();
            for (index, unit) in units.iter().step_by(1 << x_shift).enumerate() {
                if !unit.has_edge(usize::from(is_chroma), Between::Rows, edge) {
                    continue;
                }
                // rows inside of chroma blocks that lie half out of the picture
                if x_shift == 1 && edge % 2 == 1 && start[0] + 2 * index == self.columns - 1 {
                    continue;
                }
                pieces.push(self.piece(unit, is_chroma, first + index * LANES, edge, is_last));
                if pieces.count == PIECES {
                    pieces.filter(plane, Between::Rows, self.bit_depth);
                }
            }
            pieces.filter(plane, Between::Rows, self.bit_depth);
        }
    }
}

/// A row of superblocks of a plane that a thread filters.
pub(super) struct Band<'a, S> {
    is_chroma: bool,
    /// Of 8x8 units.
    row: usize,
    samples: &'a mut [S],
    stride: usize,
    /// Brings the last `REACH` rows of the band above, one superblock after the other.
    above: Option<Receiver<Vec<S>>>,
    below: Sender<Vec<S>>,
}

/// Columns of all rows of samples.
fn copied<S: Copy>(samples: &[S], stride: usize, columns: Range<usize>) -> Vec<S> {
    let rows = samples.chunks_exact(stride);
    let mut copy = Vec::with_capacity(rows.len() * columns.len());
    for row in rows {
        copy.extend_from_slice(&row[columns.clone()]);
    }
    copy
}

/// Collects pieces.
struct Pieces {
    pieces: [Piece; PIECES],
    count: usize,
}

impl Pieces {
    #[inline(always)]
    const fn new() -> Self {
        let none = Piece {
            position: 0,
            size: TransformSize::T4x4,
            strength: Strength {
                limit: 0,
                edge_limit: 0,
                variance: 0,
            },
        };
        Self {
            pieces: [none; PIECES],
            count: 0,
        }
    }

    #[inline(always)]
    fn push(&mut self, piece: Piece) {
        self.pieces[self.count] = piece;
        self.count += 1;
    }

    #[inline(always)]
    fn filter<S: Sample>(&mut self, plane: &mut Area<'_, S>, between: Between, bit_depth: u8) {
        if self.count > 0 {
            S::filter_pieces(plane, &self.pieces[..self.count], between, bit_depth);
            self.count = 0;
        }
    }
}

/// How far the filter of an edge reaches, as the size of a transform.
const fn filter_size(transform: TransformSize, edge: usize, is_last: bool) -> TransformSize {
    match transform {
        TransformSize::T4x4 if !edge.is_multiple_of(8) => TransformSize::T4x4,
        TransformSize::T4x4 | TransformSize::T8x8 => TransformSize::T8x8,
        _ if is_last => TransformSize::T8x8,
        _ => TransformSize::T16x16,
    }
}
