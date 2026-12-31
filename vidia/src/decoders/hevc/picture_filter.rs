//! What happens to rows of tree blocks once they are decoded: filters, storage of the motion, and hiding of lost blocks.

use crate::decoders::hevc::{
    deblock,
    format::{Format, Sample},
    layout::Layout,
    picture::{
        Exemption, LOG2_CELL, LOG2_STORED_MOTION, LOG2_UNIT, Motion, Output, Reference, SliceFilter, StoredMotion, Work,
    },
    picture_set::PictureSet,
    sao,
    sequence::Sequence,
    slice_decoder::SliceContext,
};

/// Rows above the lower border of filtered tree blocks that are not final: three still change with the edge below them,
/// and one more needs the first of those for its offsets.
const UNFINISHED_ROWS: usize = 4;

pub struct PictureFilter<F: Format> {
    output: Output<F>,
    /// Blocks to decode before the filters may start, as others still need the samples in front of them.
    awaited: usize,
    /// Decoded blocks in every row.
    decoded: Vec<usize>,
    /// Rows of blocks through the deblocking filter.
    filtered: usize,
    /// Rows of samples that are finished.
    finished: usize,
}

impl<F: Format> PictureFilter<F> {
    pub fn new(output: Output<F>, layout: &Layout, needs_unfiltered: bool) -> Self {
        Self {
            output,
            awaited: if needs_unfiltered {
                layout.rows * layout.columns
            } else {
                0
            },
            decoded: vec![0; layout.rows],
            filtered: 0,
            finished: 0,
        }
    }

    /// Goes on as far as possible after the block at this position was decoded.
    pub fn block_done(&mut self, slice: &SliceContext<'_, F>, work: &mut Work<F>, (column, row): (usize, usize)) {
        self.store_motion(slice, work, (column, row));
        self.count(work, (slice.sequence, slice.set, slice.layout), row);
    }

    fn count(&mut self, work: &mut Work<F>, sets: (&Sequence, &PictureSet, &Layout), row: usize) {
        let (sequence, set, layout) = sets;
        self.decoded[row] += 1;
        self.awaited = self.awaited.saturating_sub(1);
        if self.awaited > 0 {
            return;
        }
        while self.filtered < layout.rows && self.decoded[self.filtered] == layout.columns {
            if work.has_samples && work.smooths_edges {
                deblock::filter_row(work, sequence, set, self.filtered);
            }
            self.filtered += 1;
            let height = sequence.height as usize;
            let below = self.filtered << sequence.log2_ctb;
            let end = if below >= height {
                height
            } else {
                below - UNFINISHED_ROWS
            };
            self.finish_rows(work, sets, end);
            self.output.motion.finish(below >> LOG2_STORED_MOTION);
        }
    }

    fn finish_rows(&mut self, work: &Work<F>, sets: (&Sequence, &PictureSet, &Layout), end: usize) {
        let start = std::mem::replace(&mut self.finished, end);
        let sizes = work.planes.each_ref().map(|plane| plane.size);
        let mut sizes = sizes.iter();
        let targets = self.output.planes.each_mut().map(|plane| {
            let stride = plane.stride();
            let down = sizes.next().map_or(0, |size| size.down);
            let rows = if plane.count() == 0 {
                0..0
            } else {
                start >> down..end >> down
            };
            (plane.write(rows), stride)
        });
        if work.has_samples {
            sao::filter_rows(work, sets, start..end, targets);
        }
        for (plane, size) in self.output.planes.iter_mut().zip(&work.planes) {
            plane.finish(end >> size.size.down);
        }
    }

    /// Clause 8.5.3.2.9 looks only at the motion of the first unit in blocks of 16x16.
    fn store_motion(&mut self, slice: &SliceContext<'_, F>, work: &Work<F>, (column, row): (usize, usize)) {
        if !slice.sequence.has_temporal_motion || !work.has_motion {
            return;
        }
        let entry =
            |motion: &Motion, list: usize| slice.lists[list].get(usize::try_from(motion.references[list]).ok()?);
        self.fill_motion(slice.sequence, (column, row), |x, y| {
            let motion = &work.motion[work.unit_at(x, y)];
            let mut stored = StoredMotion::default();
            for list in 0..2 {
                if let Some(entry) = entry(motion, list) {
                    stored.vectors[list] = motion.vectors[list];
                    stored.orders[list] = entry.picture.order;
                    stored.is_used[list] = true;
                    stored.is_long_term[list] = entry.is_long_term;
                }
            }
            stored
        });
    }

    fn fill_motion(
        &mut self,
        sequence: &Sequence,
        (column, row): (usize, usize),
        motion: impl Fn(usize, usize) -> StoredMotion,
    ) {
        let log2_places = sequence.log2_ctb - LOG2_STORED_MOTION;
        let (stride, count) = (self.output.motion.stride(), self.output.motion.count());
        let columns = column << log2_places..((column + 1) << log2_places).min(stride);
        for row in row << log2_places..((row + 1) << log2_places).min(count) {
            let target = &mut self.output.motion.write(row..row + 1)[columns.clone()];
            for (target, column) in target.iter_mut().zip(columns.clone()) {
                *target = motion(column << LOG2_STORED_MOTION, row << LOG2_STORED_MOTION);
            }
        }
    }

    /// Fills blocks that no slice had with those of another picture, or with grey. Tells whether there were any.
    pub fn finish(
        mut self,
        work: &mut Work<F>,
        (sequence, set, layout): (&Sequence, &PictureSet, &Layout),
        substitute: Option<&Reference<F>>,
    ) -> bool {
        let is_lost = |work: &Work<F>, block: usize| work.blocks[block].slice == 0;
        let has_lost = (0..work.blocks.len()).any(|block| is_lost(work, block));
        if !has_lost {
            return false;
        }
        // nobody looks at the rest
        if !work.has_samples && !work.has_motion {
            self.finish_rows(work, (sequence, set, layout), sequence.height as usize);
            return true;
        }
        if work.slices.is_empty() {
            work.slices.push(SliceFilter {
                address: 0,
                beta_offset: 0,
                tc_offset: 0,
                filters_across: true,
            });
        }
        for row in 0..layout.rows {
            for column in 0..layout.columns {
                if is_lost(work, row * layout.columns + column) {
                    if work.has_samples {
                        hide(work, sequence, (column, row), substitute);
                    }
                    self.fill_motion(sequence, (column, row), |_, _| StoredMotion::default());
                    self.count(work, (sequence, set, layout), row);
                }
            }
        }
        true
    }
}

fn hide<F: Format>(
    work: &mut Work<F>,
    sequence: &Sequence,
    (column, row): (usize, usize),
    substitute: Option<&Reference<F>>,
) {
    let side = 1_usize << sequence.log2_ctb;
    let (x, y) = (column << sequence.log2_ctb, row << sequence.log2_ctb);
    let (width, height) = (
        side.min(sequence.width as usize - x),
        side.min(sequence.height as usize - y),
    );
    for (plane, target) in work.planes.iter_mut().enumerate() {
        let size = target.size;
        if size.width == 0 || !work.has_samples {
            continue;
        }
        let rows = y >> size.down..(y + height) >> size.down;
        let columns = x >> size.across..(x + width) >> size.across;
        let grey = F::Sample::new(1 << (sequence.depths[usize::from(plane > 0)] - 1));
        let source = substitute.map(|picture| &picture.planes[plane]);
        let source = source.map(|source| (source.read(rows.clone()), source.stride()));
        let stride = target.stride;
        for (index, row) in rows.enumerate() {
            let target = &mut target.samples[row * stride..][columns.clone()];
            match source {
                Some((samples, stride)) => target.copy_from_slice(&samples[index * stride..][columns.clone()]),
                None => target.fill(grey),
            }
        }
    }
    work.reach_row(sequence, row);
    let (unit, units) = (work.unit_at(x, y), work.units);
    Work::<F>::fill(
        &mut work.motion,
        units,
        unit,
        (width >> LOG2_UNIT, height >> LOG2_UNIT),
        Motion::NONE,
    );
    let (cell, cells) = (work.cell_at(x, y), work.cells);
    let size = (width >> LOG2_CELL, height >> LOG2_CELL);
    Work::<F>::fill(&mut work.qp, cells, cell, size, 0);
    Work::<F>::fill(&mut work.vertical_edges, cells, cell, size, [0; 2]);
    Work::<F>::fill(&mut work.horizontal_edges, cells, cell, size, [0; 2]);
    if work.has_exempt {
        Work::<F>::fill(&mut work.exemptions, cells, cell, size, Exemption::None);
    }
}
