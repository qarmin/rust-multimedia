//! Reading the modes of blocks, VP9 bitstream specification, sections 6.4.3 to 6.4.18.

use std::ops::Range;

use super::{
    adaptation::Counts,
    block::{BlockInfo, BlockSize, Interpolation, Mode, Partition, Reference, SUPERBLOCK, TransformSize, Vector},
    contexts::{self, Neighbours},
    header::FrameHeader,
    knowledge::Knowledge,
    motion::Predictions,
    probabilities::{Modes, Probabilities, ReferenceMode, TransformMode},
    probability_tables::{KEY_PARTITION, KEY_UV_MODE, KEY_Y_MODE},
    segmentation::Segmentation,
    tables::{
        INTER_MODE_TREE, INTERPOLATION_TREE, INTRA_MODE_TREE, PARTITION_TREE, SIZE_GROUP, TRANSFORM_TREES, WIDTH_LOG2,
    },
    tile_bits::TileBits,
};
use crate::decoders::common::bool_decoder::Decisions;

/// In 8x8 units.
#[derive(Clone, Copy, Debug)]
pub(super) struct Place {
    pub(super) row: usize,
    pub(super) column: usize,
}

/// What all tiles of a frame share.
pub(super) struct FrameContext<'a> {
    pub(super) header: &'a FrameHeader,
    pub(super) segmentation: &'a Segmentation,
    pub(super) probabilities: &'a Probabilities,
    pub(super) modes: Modes,
    /// In 8x8 units.
    pub(super) columns: usize,
    pub(super) rows: usize,
    /// Blocks of the frame before, if its vectors may be used.
    pub(super) previous_blocks: Option<&'a [BlockInfo]>,
    pub(super) previous_segments: &'a [u8],
    /// References that cannot be used, only told when no samples are made and nobody else would notice.
    pub(super) lacks_references: [bool; 3],
    /// Only when no samples are made and somebody asks for it.
    pub(super) knowledge: Option<Knowledge<'a>>,
}

/// Flags of the 4x4 units on a side of the current blocks for each plane: whether they had coefficients.
pub(super) type NonzeroRow = [Vec<bool>; 3];

/// Contexts from the blocks above, kept over the whole width.
#[derive(Clone)]
pub(super) struct AboveContexts {
    pub(super) nonzero: NonzeroRow,
    partition: Vec<u8>,
    segment_predicted: Vec<bool>,
}

impl AboveContexts {
    pub(super) fn new(columns: usize) -> Self {
        let columns = columns.next_multiple_of(SUPERBLOCK);
        Self {
            nonzero: std::array::from_fn(|_| vec![false; columns * 2]),
            partition: vec![0; columns],
            segment_predicted: vec![false; columns],
        }
    }
}

/// Contexts from the blocks to the left within a row of superblocks.
#[derive(Clone, Default)]
pub(super) struct LeftContexts {
    pub(super) nonzero: [[bool; SUPERBLOCK * 2]; 3],
    partition: [u8; SUPERBLOCK],
    segment_predicted: [bool; SUPERBLOCK],
}

pub(super) struct Parser<'a, B> {
    pub(super) frame: &'a FrameContext<'a>,
    pub(super) bits: B,
    pub(super) counts: &'a mut Counts,
    /// Of the whole frame, row by row.
    pub(super) blocks: &'a mut [BlockInfo],
    pub(super) segments: &'a mut [u8],
    pub(super) above: &'a mut AboveContexts,
    pub(super) left: LeftContexts,
    /// Columns of the tile.
    pub(super) columns: Range<usize>,
    pub(super) fault: Option<&'static str>,
}

/// Where the quarters start that share the mode of a part of a block, and how many each of them covers.
fn parts(size: BlockSize) -> impl Iterator<Item = (usize, [usize; 4])> {
    let (wide, high) = (size.width() == 8, size.height() == 8);
    let starts: &[usize] = match (wide, high) {
        (true, _) => &[0, 2],
        (_, true) => &[0, 1],
        _ => &[0, 1, 2, 3],
    };
    starts.iter().map(move |&start| {
        let (right, below) = (usize::from(wide), if high { 2 } else { 0 });
        (start, [start, start + right, start + below, start + right + below])
    })
}

pub(super) trait ReadTree {
    fn tree(&mut self, tree: &[i8], probabilities: &[u8]) -> usize;
}

impl<D: Decisions> ReadTree for D {
    fn tree(&mut self, tree: &[i8], probabilities: &[u8]) -> usize {
        let mut node = 0;
        loop {
            let next = tree[node + usize::from(self.bool(probabilities[node >> 1]))];
            if next <= 0 {
                return usize::from(next.unsigned_abs());
            }
            node = next as usize;
        }
    }
}

impl<B: TileBits> Parser<'_, B> {
    const fn index(&self, place: Place) -> usize {
        place.row * self.frame.columns + place.column
    }

    pub(super) fn has_above(place: Place) -> bool {
        place.row > 0
    }

    pub(super) fn has_left(&self, place: Place) -> bool {
        place.column > self.columns.start
    }

    fn neighbours(blocks: &[BlockInfo], index: usize, stride: usize, above: bool, left: bool) -> Neighbours<'_> {
        [above.then(|| &blocks[index - stride]), left.then(|| &blocks[index - 1])]
    }

    pub(super) fn read_partition(&mut self, place: Place, size: BlockSize) -> Partition {
        let units = size.columns();
        let half = units / 2;
        let has_rows = place.row + half < self.frame.rows;
        let has_columns = place.column + half < self.frame.columns;
        let level = usize::from(WIDTH_LOG2[size as usize] - 1);
        let mask = SUPERBLOCK as u8 >> level;
        let above = self.above.partition[place.column..][..units]
            .iter()
            .any(|&context| context & mask != 0);
        let left = self.left.partition[place.row % SUPERBLOCK..][..units]
            .iter()
            .any(|&context| context & mask != 0);
        let context = level * 4 + usize::from(left) * 2 + usize::from(above);
        let probabilities = if self.frame.header.is_intra() {
            &KEY_PARTITION[context]
        } else {
            &self.frame.probabilities.partition[context]
        };
        let bits = &mut self.bits;
        let partition = match (has_rows, has_columns) {
            (true, true) => Partition::ALL[bits.tree(&PARTITION_TREE, probabilities)],
            (false, true) if !bits.bool(probabilities[1]) => Partition::Horizontal,
            (true, false) if !bits.bool(probabilities[2]) => Partition::Vertical,
            _ => Partition::Split,
        };
        self.counts.partition[context][partition as usize] += 1;
        partition
    }

    /// Remembers how small the blocks of an area are.
    pub(super) fn set_partition_context(&mut self, place: Place, area: BlockSize, block: BlockSize) {
        const SMALLEST: usize = 15;
        let units = area.columns();
        self.above.partition[place.column..][..units].fill((SMALLEST / (block.width() / 4)) as u8);
        self.left.partition[place.row % SUPERBLOCK..][..units].fill((SMALLEST / (block.height() / 4)) as u8);
    }

    pub(super) fn store(&mut self, place: Place, info: &BlockInfo) {
        let columns = info.size.columns().min(self.frame.columns - place.column);
        let rows = info.size.rows().min(self.frame.rows - place.row);
        let start = self.index(place);
        for row in self.blocks[start..].chunks_mut(self.frame.columns).take(rows) {
            row[..columns].fill(*info);
        }
    }

    pub(super) fn read_block(&mut self, place: Place, size: BlockSize) -> BlockInfo {
        let mut info = BlockInfo {
            size,
            ..BlockInfo::default()
        };
        let index = self.index(place);
        let (has_above, has_left) = (Self::has_above(place), self.has_left(place));
        let near = Self::neighbours(self.blocks, index, self.frame.columns, has_above, has_left)
            .map(Option::<&BlockInfo>::copied);
        let near = [near[0].as_ref(), near[1].as_ref()];
        let is_intra_frame = self.frame.header.is_intra();
        info.segment = self.read_segment(place, size);
        info.skip = self.read_skip(info.segment, near);
        if is_intra_frame {
            info.transform = self.read_transform(size, true, near);
            self.read_key_modes(&mut info, near);
        } else {
            let is_inter = self.read_is_inter(info.segment, near);
            info.transform = self.read_transform(size, !info.skip || !is_inter, near);
            if is_inter {
                self.read_inter_modes(&mut info, place, near);
            } else {
                self.read_intra_modes(&mut info);
            }
        }
        info
    }

    fn read_segment(&mut self, place: Place, size: BlockSize) -> u8 {
        let segmentation = self.frame.segmentation;
        if !segmentation.is_enabled {
            return 0;
        }
        let is_intra_frame = self.frame.header.is_intra();
        let columns = size.columns().min(self.frame.columns - place.column);
        let rows = size.rows().min(self.frame.rows - place.row);
        let start = self.index(place);
        let stride = self.frame.columns;
        let previous = self.frame.previous_segments;
        let predict = || {
            let rows = previous[start..].chunks(stride).take(rows);
            rows.flat_map(|row| &row[..columns]).min().copied().unwrap_or(0)
        };
        let Some(update) = &segmentation.map_update else {
            return if is_intra_frame { 0 } else { predict() };
        };
        let segment = match update.prediction {
            Some(probabilities) if !is_intra_frame => {
                let above = &mut self.above.segment_predicted[place.column..][..size.columns()];
                let left = &mut self.left.segment_predicted[place.row % SUPERBLOCK..][..size.rows()];
                let context = usize::from(above[0]) + usize::from(left[0]);
                let is_predicted = self.bits.bool_or(probabilities[context], true);
                above.fill(is_predicted);
                left.fill(is_predicted);
                if is_predicted {
                    predict()
                } else {
                    update.read_segment(&mut self.bits)
                }
            }
            _ => update.read_segment(&mut self.bits),
        };
        for row in self.segments[start..].chunks_mut(stride).take(rows) {
            row[..columns].fill(segment);
        }
        segment
    }

    fn read_skip(&mut self, segment: u8, near: Neighbours<'_>) -> bool {
        if self.frame.segmentation.skips(segment) {
            return true;
        }
        let context = contexts::skip(near);
        let skip = self.bits.bool_or(self.frame.probabilities.skip[context], true);
        self.counts.skip[context][usize::from(skip)] += 1;
        skip
    }

    fn read_transform(&mut self, size: BlockSize, may_choose: bool, near: Neighbours<'_>) -> TransformSize {
        let largest = size.max_transform();
        match self.frame.modes.transform {
            TransformMode::ByBlock if may_choose && !size.is_below_8x8() => {
                let context = contexts::transform(near, largest);
                let group = largest as usize;
                let probabilities = &self.frame.probabilities.transform[group][context];
                let chosen = self.bits.tree(TRANSFORM_TREES[group - 1], probabilities);
                self.counts.transform[group][context][chosen] += 1;
                TransformSize::ALL[chosen]
            }
            mode => largest.min(mode.largest()),
        }
    }

    fn read_key_modes(&mut self, info: &mut BlockInfo, [above, left]: Neighbours<'_>) {
        let above = above.map_or([Mode::Dc; 4], |block| block.intra_modes);
        let left = left.map_or([Mode::Dc; 4], |block| block.intra_modes);
        let bits = &mut self.bits;
        let mut read = |above: Mode, left: Mode| {
            Mode::INTRA[bits.tree(&INTRA_MODE_TREE, &KEY_Y_MODE[above as usize][left as usize])]
        };
        if info.size.is_below_8x8() {
            for (start, covered) in parts(info.size) {
                let above = if start < 2 {
                    above[2 + start]
                } else {
                    info.intra_modes[start - 2]
                };
                let left = if start % 2 == 0 {
                    left[start + 1]
                } else {
                    info.intra_modes[start - 1]
                };
                let mode = read(above, left);
                for part in covered {
                    info.intra_modes[part] = mode;
                }
            }
        } else {
            info.intra_modes = [read(above[2], left[1]); 4];
        }
        info.mode = info.intra_modes[3];
        info.chroma_mode = Mode::INTRA[self.bits.tree(&INTRA_MODE_TREE, &KEY_UV_MODE[info.mode as usize])];
    }

    /// Intra modes of a block in a frame with inter prediction.
    fn read_intra_modes(&mut self, info: &mut BlockInfo) {
        let mut read = |context: usize| {
            let mode = self
                .bits
                .tree(&INTRA_MODE_TREE, &self.frame.probabilities.luma_mode[context]);
            self.counts.luma_mode[context][mode] += 1;
            Mode::INTRA[mode]
        };
        if info.size.is_below_8x8() {
            for (_, covered) in parts(info.size) {
                let mode = read(0);
                for part in covered {
                    info.intra_modes[part] = mode;
                }
            }
        } else {
            info.intra_modes = [read(usize::from(SIZE_GROUP[info.size as usize])); 4];
        }
        info.mode = info.intra_modes[3];
        let context = info.mode as usize;
        let mode = self
            .bits
            .tree(&INTRA_MODE_TREE, &self.frame.probabilities.chroma_mode[context]);
        self.counts.chroma_mode[context][mode] += 1;
        info.chroma_mode = Mode::INTRA[mode];
    }

    fn read_is_inter(&mut self, segment: u8, near: Neighbours<'_>) -> bool {
        if let Some(reference) = self.frame.segmentation.reference(segment) {
            return reference != Reference::None;
        }
        let context = contexts::is_inter(near);
        let is_inter = self.bits.bool_or(self.frame.probabilities.is_inter[context], true);
        self.counts.is_inter[context][usize::from(is_inter)] += 1;
        is_inter
    }

    fn read_references(&mut self, segment: u8, near: Neighbours<'_>) -> [Reference; 2] {
        if let Some(reference) = self.frame.segmentation.reference(segment) {
            return [reference, Reference::None];
        }
        let (bits, probabilities) = (&mut self.bits, self.frame.probabilities);
        let compound = self.frame.modes.compound;
        let is_compound = match self.frame.modes.reference {
            ReferenceMode::Single => false,
            ReferenceMode::Compound => true,
            ReferenceMode::ByBlock => {
                let context = contexts::is_compound(near, compound);
                let is_compound = bits.bool(probabilities.is_compound[context]);
                self.counts.is_compound[context][usize::from(is_compound)] += 1;
                is_compound
            }
        };
        if is_compound {
            let sign_bias = self.frame.header.sign_bias;
            let context = contexts::compound_reference(near, compound, sign_bias);
            let choice = usize::from(bits.bool(probabilities.compound_reference[context]));
            self.counts.compound_reference[context][choice] += 1;
            let mut references = [compound.fixed, compound.variable[choice]];
            if sign_bias[compound.fixed as usize] {
                references.swap(0, 1);
            }
            return references;
        }
        let context = contexts::is_not_last(near);
        let is_not_last = bits.bool(probabilities.single_reference[context][0]);
        self.counts.single_reference[context][0][usize::from(is_not_last)] += 1;
        if !is_not_last {
            return [Reference::Last, Reference::None];
        }
        let context = contexts::is_alternate(near);
        let is_alternate = bits.bool(probabilities.single_reference[context][1]);
        self.counts.single_reference[context][1][usize::from(is_alternate)] += 1;
        let reference = if is_alternate {
            Reference::Alternate
        } else {
            Reference::Golden
        };
        [reference, Reference::None]
    }

    fn read_inter_mode(&mut self, context: usize) -> Mode {
        let mode = self
            .bits
            .tree(&INTER_MODE_TREE, &self.frame.probabilities.inter_mode[context]);
        self.counts.inter_mode[context][mode] += 1;
        Mode::INTER[mode]
    }

    fn read_interpolation(&mut self, near: Neighbours<'_>) -> Interpolation {
        self.frame.header.interpolation.unwrap_or_else(|| {
            let context = contexts::interpolation(near);
            let probabilities = &self.frame.probabilities.interpolation[context];
            let filter = self.bits.tree(&INTERPOLATION_TREE, probabilities);
            self.counts.interpolation[context][filter] += 1;
            Interpolation::SWITCHABLE[filter]
        })
    }

    fn read_inter_modes(&mut self, info: &mut BlockInfo, place: Place, near: Neighbours<'_>) {
        let size = info.size;
        info.references = self.read_references(info.segment, near);
        let used = 1 + usize::from(info.is_compound());
        let mode_context = self.inter_mode_context(place, size);
        let mut best = [Predictions::default(); 2];
        for (best, &reference) in best.iter_mut().zip(&info.references).take(used) {
            *best = self.predict_vectors(place, size, reference);
        }
        if self.frame.segmentation.skips(info.segment) {
            info.mode = Mode::Zero;
            if size.is_below_8x8() {
                self.fault.get_or_insert("size of a skipped VP9 block");
            }
        } else if !size.is_below_8x8() {
            info.mode = self.read_inter_mode(mode_context);
        }
        info.interpolation = self.read_interpolation(near);
        if !size.is_below_8x8() {
            for index in 0..used {
                info.vectors[index] = [self.read_new_vector(info.mode, best[index], best[index].nearest); 4];
            }
            return;
        }
        for (part, covered) in parts(size) {
            info.mode = self.read_inter_mode(mode_context);
            let mut vectors = [Vector::default(); 2];
            for index in 0..used {
                let predictions = if matches!(info.mode, Mode::Nearest | Mode::Near) {
                    self.predict_part(place, size, info.references[index], part, &info.vectors[index])
                } else {
                    Predictions::default()
                };
                vectors[index] = self.read_new_vector(info.mode, predictions, best[index].nearest);
            }
            for (parts, vector) in info.vectors.iter_mut().zip(vectors) {
                for part in covered {
                    parts[part] = vector;
                }
            }
        }
    }

    /// The vector that a mode stands for, read as a difference to the best prediction if it is a new one.
    fn read_new_vector(&mut self, mode: Mode, predictions: Predictions, best: Vector) -> Vector {
        match mode {
            Mode::Nearest => predictions.nearest,
            Mode::Near => predictions.near,
            Mode::New => self.read_vector(best),
            _ => Vector::default(),
        }
    }
}
