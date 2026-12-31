//! Writes coding tree blocks in which everything is skipped, clauses 7.3.8.2 to 7.3.8.5.

use std::ops::Range;

use crate::decoders::{
    common::{arithmetic_writer::ArithmeticWriter, bit_writer::BitWriter},
    hevc::{
        arithmetic::Contexts, context_tables::context, picture::LOG2_CELL, picture_set::PictureSet, sequence::Sequence,
        slice_decoder::context_kind, slice_header::SliceHeader,
    },
};

pub struct Skipped<'a> {
    sequence: &'a Sequence,
    set: &'a PictureSet,
    header: &'a SliceHeader,
    /// Address of the first block.
    first: usize,
    fresh: Contexts,
    contexts: Contexts,
    /// Behind the second block of the row above.
    row_contexts: Option<Contexts>,
    /// Depth of the coding tree in each cell.
    depths: Vec<u8>,
}

impl<'a> Skipped<'a> {
    pub fn new(sequence: &'a Sequence, set: &'a PictureSet, header: &'a SliceHeader, first: usize) -> Self {
        let fresh = Contexts::new(context_kind(header), header.qp);
        let cells = (sequence.width >> LOG2_CELL) as usize * (sequence.height >> LOG2_CELL) as usize;
        Self {
            sequence,
            set,
            header,
            first,
            contexts: fresh.clone(),
            fresh,
            row_contexts: None,
            depths: vec![0; cells],
        }
    }

    /// The coded blocks, each part on its own.
    pub fn parts(&mut self, blocks: Range<usize>) -> Vec<Vec<u8>> {
        let columns = self.sequence.columns() as usize;
        let mut parts = Vec::new();
        let mut next = blocks.start;
        while next < blocks.end {
            let end = if self.set.has_wavefronts {
                ((next / columns + 1) * columns).min(blocks.end)
            } else {
                blocks.end
            };
            parts.push(self.part(next..end, end == blocks.end));
            next = end;
        }
        parts
    }

    fn part(&mut self, blocks: Range<usize>, is_last: bool) -> Vec<u8> {
        let columns = self.sequence.columns() as usize;
        let mut bits = BitWriter::default();
        let mut writer = ArithmeticWriter::new(&mut bits);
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
            writer.terminate(is_last && block + 1 == blocks.end);
        }
        if !is_last {
            writer.terminate(true);
        }
        bits.take()
    }

    const fn is_inside(&self, block: usize) -> bool {
        block >= self.first
    }

    fn put(&mut self, writer: &mut ArithmeticWriter<'_>, context: usize, bin: bool) {
        let (ranges, is_least) = self.contexts.code(context, bin);
        writer.decide(ranges, is_least);
    }

    fn block(&mut self, writer: &mut ArithmeticWriter<'_>, (column, row): (usize, usize)) {
        let columns = self.sequence.columns() as usize;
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
        self.tree(
            writer,
            (column << log2_side, row << log2_side),
            (log2_side, 0),
            neighbours,
        );
    }

    /// `neighbours` tells whether the tree blocks to the left and above belong to the slice.
    fn tree(
        &mut self,
        writer: &mut ArithmeticWriter<'_>,
        (x, y): (usize, usize),
        (log2_side, depth): (u32, u8),
        neighbours: [bool; 2],
    ) {
        let (width, height) = (self.sequence.width as usize, self.sequence.height as usize);
        let side = 1 << log2_side;
        let stride = width >> LOG2_CELL;
        let mask = (1 << self.sequence.log2_ctb) - 1;
        let cell = (y >> LOG2_CELL) * stride + (x >> LOG2_CELL);
        let left = (x & mask != 0 || neighbours[0]).then(|| cell - 1);
        let above = (y & mask != 0 || neighbours[1]).then(|| cell - stride);
        let around = [left, above].into_iter().flatten();
        let can_split = log2_side > self.sequence.log2_smallest_coding;
        if can_split && (x + side > width || y + side > height) {
            let half = side / 2;
            for (x, y) in [(x, y), (x + half, y), (x, y + half), (x + half, y + half)] {
                if x < width && y < height {
                    self.tree(writer, (x, y), (log2_side - 1, depth + 1), neighbours);
                }
            }
            return;
        }
        if can_split {
            let deeper = around.clone().filter(|&cell| self.depths[cell] > depth).count();
            self.put(writer, context::SPLIT_CODING + deeper, false);
        }
        if self.set.has_lossless_blocks {
            self.put(writer, context::LOSSLESS, false);
        }
        self.put(writer, context::SKIP + around.count(), true);
        if self.header.merge_candidates > 1 {
            self.put(writer, context::MERGE_INDEX, false);
        }
        let cells = side >> LOG2_CELL;
        for row in self.depths[cell..].chunks_mut(stride).take(cells) {
            row[..cells].fill(depth);
        }
    }
}
