//! Writes coding tree blocks behind the readable ones of a slice without prediction from other pictures. They continue the row
//! above them, clauses 7.3.8.2 to 7.3.8.8, or are grey when nothing is above.

use std::ops::Range;

use crate::decoders::{
    common::arithmetic_writer::{Continuation, Cut},
    hevc::{
        arithmetic::Contexts,
        context_tables::context,
        intra::{DC, PLANAR, VERTICAL},
        picture::{BlockState, LOG2_CELL},
        picture_set::PictureSet,
        sequence::Sequence,
        slice_decoder::context_kind,
        slice_header::SliceHeader,
    },
};

/// The readable part of a slice.
pub struct Readable<'a> {
    pub payload: &'a [u8],
    /// Behind the last block that stays.
    pub cut: &'a Cut,
    /// Of all blocks that stay.
    pub states: &'a [BlockState],
}

pub struct Plain<'a> {
    sequence: &'a Sequence,
    set: &'a PictureSet,
    header: &'a SliceHeader,
    /// Address of the first block of the slice.
    first: usize,
    fresh: Contexts,
    contexts: Contexts,
    /// Behind the second block of the row above.
    row_contexts: Option<Contexts>,
    /// Mode of intra prediction and depth of the coding tree in each cell.
    cells: Vec<(u8, u8)>,
}

/// A node of the coding tree.
#[derive(Clone, Copy)]
struct Node {
    x: usize,
    y: usize,
    log2_side: u32,
    depth: u8,
}

impl<'a> Plain<'a> {
    /// `None` for sequences whose units have more to tell.
    pub fn new(sequence: &'a Sequence, set: &'a PictureSet, header: &'a SliceHeader, first: usize) -> Option<Self> {
        if sequence.screen.palette.is_some() || header.refers_to_itself {
            return None;
        }
        let fresh = Contexts::new(context_kind(header), header.qp);
        let cells = (sequence.width >> LOG2_CELL) as usize * (sequence.height >> LOG2_CELL) as usize;
        Some(Self {
            sequence,
            set,
            header,
            first,
            contexts: fresh.clone(),
            fresh,
            row_contexts: None,
            cells: vec![(DC, 0); cells],
        })
    }

    const fn columns(&self) -> usize {
        self.sequence.columns() as usize
    }

    const fn stride(&self) -> usize {
        (self.sequence.width >> LOG2_CELL) as usize
    }

    /// Goes on behind the readable part.
    fn take_over(&mut self, readable: &Readable<'_>) -> Option<Continuation> {
        let columns = self.columns();
        let (stride, side) = (self.stride(), 1_usize << (self.sequence.log2_ctb - LOG2_CELL));
        let rows = self.cells.len() / stride;
        for (block, state) in (self.first..).zip(readable.states) {
            let (left, top) = (block % columns * side, block / columns * side);
            let (right, bottom) = ((left + side).min(stride) - 1, (top + side).min(rows) - 1);
            for (row, &cell) in (top..=bottom).zip(&state.right) {
                self.cells[row * stride + right] = cell;
            }
            for (column, &depth) in (left..=right).zip(&state.below) {
                self.cells[bottom * stride + column].1 = depth;
            }
            if block % columns == 1 {
                self.row_contexts = Some(state.contexts.clone());
            }
        }
        self.contexts = readable.states.last()?.contexts.clone();
        Continuation::behind(readable.cut, readable.payload)
    }

    /// The coded blocks, each part on its own. The first part begins with the payload in front of the blocks when there is a
    /// readable one.
    pub fn parts(mut self, readable: Option<&Readable<'_>>, blocks: Range<usize>) -> Option<Vec<Vec<u8>>> {
        let columns = self.columns();
        let mut parts = Vec::new();
        let mut writer = match readable {
            Some(readable) => {
                let mut writer = self.take_over(readable)?;
                writer.go_on();
                if self.set.has_wavefronts && blocks.start.is_multiple_of(columns) {
                    parts.push(writer.end());
                    writer = Continuation::new();
                }
                writer
            }
            None => Continuation::new(),
        };
        for block in blocks.clone() {
            let (column, row) = (block % columns, block / columns);
            if self.set.has_wavefronts && column == 0 {
                let has_kept = row > 0 && columns > 1 && self.is_inside(block + 1 - columns);
                let kept = self.row_contexts.clone().filter(|_| has_kept);
                self.contexts = kept.unwrap_or_else(|| self.fresh.clone());
            }
            self.block(&mut writer, (column, row));
            if column == 1 {
                self.row_contexts = Some(self.contexts.clone());
            }
            if block + 1 == blocks.end {
                break;
            }
            writer.go_on();
            if self.set.has_wavefronts && column + 1 == columns {
                parts.push(std::mem::replace(&mut writer, Continuation::new()).end());
            }
        }
        parts.push(writer.end());
        Some(parts)
    }

    const fn is_inside(&self, block: usize) -> bool {
        block >= self.first
    }

    fn put(&mut self, writer: &mut Continuation, context: usize, bin: bool) {
        let (ranges, is_least) = self.contexts.code(context, bin);
        writer.decide(ranges, is_least);
    }

    fn block(&mut self, writer: &mut Continuation, (column, row): (usize, usize)) {
        let columns = self.columns();
        let block = row * columns + column;
        let neighbours = [
            column > 0 && self.is_inside(block - 1),
            row > 0 && self.is_inside(block.wrapping_sub(columns)),
        ];
        if self.header.offsets != [false; 2] {
            for _ in neighbours.iter().filter(|&&exists| exists) {
                self.put(writer, context::SAO_MERGE, false);
            }
            for _ in self.header.offsets.iter().filter(|&&has_offsets| has_offsets) {
                self.put(writer, context::SAO_KIND, false);
            }
        }
        let log2_side = self.sequence.log2_ctb;
        let root = Node {
            x: column << log2_side,
            y: row << log2_side,
            log2_side,
            depth: 0,
        };
        self.tree(writer, root, neighbours);
    }

    /// `neighbours` tells whether the tree blocks to the left and above belong to the slice.
    fn tree(&mut self, writer: &mut Continuation, node: Node, neighbours: [bool; 2]) {
        let (width, height) = (self.sequence.width as usize, self.sequence.height as usize);
        let Node { x, y, log2_side, depth } = node;
        let side = 1 << log2_side;
        let stride = self.stride();
        let mask = (1 << self.sequence.log2_ctb) - 1;
        let cell = (y >> LOG2_CELL) * stride + (x >> LOG2_CELL);
        let left = (x & mask != 0 || neighbours[0]).then(|| self.cells[cell - 1]);
        let above = (y & mask != 0 || neighbours[1]).then(|| self.cells[cell - stride]);
        let can_split = log2_side > self.sequence.log2_smallest_coding;
        if can_split && (x + side > width || y + side > height) {
            let half = side / 2;
            for (x, y) in [(x, y), (x + half, y), (x, y + half), (x + half, y + half)] {
                if x < width && y < height {
                    let part = Node {
                        x,
                        y,
                        log2_side: log2_side - 1,
                        depth: depth + 1,
                    };
                    self.tree(writer, part, neighbours);
                }
            }
            return;
        }
        if can_split {
            let around = [left, above].into_iter().flatten();
            let deeper = around.filter(|&(_, other)| other > depth).count();
            self.put(writer, context::SPLIT_CODING + deeper, false);
        }
        if self.set.has_lossless_blocks {
            self.put(writer, context::LOSSLESS, false);
        }
        if !can_split {
            self.put(writer, context::PARTITION, true);
        }
        let has_pcm = |pcm: &crate::decoders::hevc::sequence::PcmFormat| {
            (pcm.log2_smallest..=pcm.log2_largest).contains(&log2_side)
        };
        if self.sequence.pcm.as_ref().is_some_and(has_pcm) {
            writer.go_on();
        }
        // the row above the tree block does not count
        let above = above.filter(|_| y & mask != 0);
        self.mode(writer, [left, above].map(|cell| cell.map_or(DC, |(mode, _)| mode)));
        self.transforms(writer, (log2_side, 0), self.sequence.chroma_format != 0);
        let cells = side >> LOG2_CELL;
        for row in self.cells[cell..].chunks_mut(stride).take(cells) {
            row[..cells].fill((VERTICAL, depth));
        }
    }

    /// Tells [`VERTICAL`] next to these modes on the left and above, clause 8.4.2.
    fn mode(&mut self, writer: &mut Continuation, [left, above]: [u8; 2]) {
        const LOWEST_ANGLE: u8 = 2;
        const REST_BITS: u32 = 5;
        let candidates = if left != above {
            let others = [PLANAR, DC, VERTICAL].into_iter();
            let third = others.into_iter().find(|&mode| mode != left && mode != above);
            [left, above, third.unwrap_or(VERTICAL)]
        } else if left < LOWEST_ANGLE {
            [PLANAR, DC, VERTICAL]
        } else {
            [left, 2 + (left + 29) % 32, 2 + (left - 2 + 1) % 32]
        };
        let place = candidates.iter().position(|&mode| mode == VERTICAL);
        self.put(writer, context::LIKELY_INTRA_MODE, place.is_some());
        if let Some(place) = place {
            writer.bypass(place > 0);
            if place > 0 {
                writer.bypass(place > 1);
            }
        } else {
            let lower = candidates.iter().filter(|&&mode| mode < VERTICAL).count();
            let rest = usize::from(VERTICAL) - lower;
            for bit in (0..REST_BITS).rev() {
                writer.bypass(rest >> bit & 1 != 0);
            }
        }
        if self.sequence.chroma_format != 0 {
            self.put(writer, context::CHROMA_INTRA_MODE, false);
        }
    }

    /// A transform tree that is as flat as possible and has no coefficients. `has_chroma` tells whether its parent might have some of
    /// chroma.
    fn transforms(&mut self, writer: &mut Continuation, (log2_side, depth): (u32, u32), has_chroma: bool) {
        const LOG2_LARGEST: usize = 5;
        const LOG2_SMALLEST_WITH_CHROMA: u32 = 3;
        let (largest, smallest) = (
            self.sequence.log2_largest_transform,
            self.sequence.log2_smallest_transform,
        );
        let is_split = log2_side > largest;
        if !is_split && log2_side > smallest && depth < self.sequence.max_depth_intra {
            self.put(
                writer,
                context::SPLIT_TRANSFORM + LOG2_LARGEST - log2_side as usize,
                false,
            );
        }
        if has_chroma {
            let is_doubled = self.sequence.chroma_format == 2 && (!is_split || log2_side == LOG2_SMALLEST_WITH_CHROMA);
            for _ in 0..if is_doubled { 4 } else { 2 } {
                self.put(writer, context::CHROMA_RESIDUAL + depth as usize, false);
            }
        }
        if is_split {
            for _ in 0..4 {
                self.transforms(writer, (log2_side - 1, depth + 1), false);
            }
        } else {
            self.put(writer, context::LUMA_RESIDUAL + usize::from(depth == 0), false);
        }
    }
}
