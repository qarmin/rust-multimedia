//! The syntax elements of one block, written in the order the decoder reads them.

use super::{FrameCoder, Place, Prediction, SUPERBLOCK, Unit, plan::Leaf};
use crate::encoders::vp9::{
    coef::{self, Kind},
    motion,
    pixel::Pixel,
    probabilities::{IS_INTER, SKIP, chroma_mode, inter_mode, interpolation, luma_mode, partition, transform},
    probability_tables::{KEY_PARTITION, KEY_UV_MODE, KEY_Y_MODE},
    symbols::{Price, Recorder, Sink, path},
    tables::{
        INTER_MODE_TREE, INTERPOLATION_TREE, INTRA_MODE_TREE, PARTITION_TREE, SIZE_GROUP, TRANSFORM_TREES, WIDTH_LOG2,
    },
    types::{BlockSize, Interpolation, Mode, Partition, TransformSize},
};

/// Context left by a block of the smallest size.
const SMALLEST_PARTITION_CONTEXT: usize = 15;

fn index_in(modes: &[Mode], mode: Mode) -> usize {
    modes.iter().position(|&candidate| candidate == mode).unwrap_or(0)
}

/// The block above and the one to the left.
pub(super) type Near = [Option<Unit>; 2];

fn is_inter_context(near: Near) -> usize {
    match near {
        [None, None] => 0,
        [Some(unit), None] | [None, Some(unit)] => 2 * usize::from(!unit.is_inter()),
        [Some(above), Some(left)] => match (above.is_inter(), left.is_inter()) {
            (true, true) => 0,
            (false, false) => 3,
            _ => 1,
        },
    }
}

fn interpolation_context(near: Near) -> usize {
    const NONE: usize = Interpolation::ALL.len();
    let [above, left] = near.map(|unit| {
        unit.filter(Unit::is_inter)
            .map_or(NONE, |unit| unit.interpolation as usize)
    });
    if left == above || above == NONE {
        left
    } else if left == NONE {
        above
    } else {
        NONE
    }
}

impl<S: Pixel> FrameCoder<'_, S> {
    pub(super) fn near(&self, (column, row): Place) -> Near {
        let index = row * self.columns + column;
        [
            (row > 0).then(|| self.units[index - self.columns]),
            (column > self.tile.start).then(|| self.units[index - 1]),
        ]
    }

    pub(super) fn skip_context(&self, place: Place) -> usize {
        self.near(place).iter().flatten().filter(|unit| unit.skip).count()
    }

    pub(super) fn partition_cost(&self, place: Place, size: BlockSize, partition: Partition) -> f32 {
        let mut price = Price::new(self.probabilities);
        self.write_partition(&mut price, place, size, partition);
        self.transforms.lambda() * price.total as f32
    }

    pub(super) fn write_partition(&self, sink: &mut impl Sink, place: Place, size: BlockSize, chosen: Partition) {
        let units = size.columns();
        let half = units / 2;
        let has_rows = place.1 + half < self.rows;
        let has_columns = place.0 + half < self.columns;
        let level = usize::from(WIDTH_LOG2[size as usize] - 1);
        let mask = (SUPERBLOCK >> level) as u8;
        let is_smaller = |contexts: &[u8; SUPERBLOCK], start: usize| {
            contexts[start % SUPERBLOCK..][..units]
                .iter()
                .any(|&context| context & mask != 0)
        };
        let above = is_smaller(&self.edges.above_partition, place.0);
        let left = is_smaller(&self.edges.left_partition, place.1);
        let context = level * 4 + usize::from(left) * 2 + usize::from(above);
        let is_key = self.is_key();
        // where a part lies outside, only one decision is left, or none
        let node = match (has_rows, has_columns) {
            (true, true) if is_key => {
                return sink.fixed_tree(&PARTITION_TREE, &KEY_PARTITION[context], chosen as usize);
            }
            (true, true) => return sink.tree(&PARTITION_TREE, partition(context), chosen as usize),
            (false, true) => Some(1),
            (true, false) => Some(2),
            (false, false) => None,
        };
        let is_split = chosen == Partition::Split;
        if is_key {
            if let Some(node) = node {
                sink.fixed(is_split, KEY_PARTITION[context][node]);
            }
            return;
        }
        if let Some(node) = node {
            sink.uncounted(is_split, partition(context) + node);
        }
        // the decoder counts the partition nevertheless
        for (node, bit) in path(&PARTITION_TREE, chosen as usize) {
            sink.count(bit, partition(context) + node);
        }
    }

    /// Remembers how small a block is.
    pub(super) fn set_partition_context(&mut self, place: Place, size: BlockSize) {
        let context = |samples: usize| (SMALLEST_PARTITION_CONTEXT / (samples / 4)) as u8;
        self.edges.above_partition[place.0 % SUPERBLOCK..][..size.columns()].fill(context(size.width()));
        self.edges.left_partition[place.1 % SUPERBLOCK..][..size.rows()].fill(context(size.height()));
    }

    pub(super) fn write_transform(&self, sink: &mut impl Sink, place: Place, size: BlockSize, chosen: TransformSize) {
        let largest = size.max_transform();
        let used = |unit: &Unit| if unit.skip { largest } else { unit.transform } as usize;
        let sum = match self.near(place) {
            [None, None] => 2 * largest as usize,
            [Some(unit), None] | [None, Some(unit)] => 2 * used(&unit),
            [Some(above), Some(left)] => used(&above) + used(&left),
        };
        let context = usize::from(sum > largest as usize);
        let group = largest as usize;
        sink.tree(TRANSFORM_TREES[group - 1], transform(group, context), chosen as usize);
    }

    /// How the block is predicted, from the choice between intra and inter prediction on, but without the transform size in between.
    pub(super) fn write_modes(&self, sink: &mut impl Sink, place: Place, size: BlockSize, prediction: Prediction) {
        if !self.is_key() {
            self.write_is_inter(sink, place, matches!(prediction, Prediction::Inter(..)));
        }
        self.write_prediction(sink, place, size, prediction);
    }

    fn write_is_inter(&self, sink: &mut impl Sink, place: Place, is_inter: bool) {
        sink.put(is_inter, IS_INTER + is_inter_context(self.near(place)));
    }

    fn write_prediction(&self, sink: &mut impl Sink, place: Place, size: BlockSize, prediction: Prediction) {
        let near = self.near(place);
        let intra = |modes: [Mode; 2]| modes.map(|mode| index_in(&Mode::INTRA, mode));
        match prediction {
            Prediction::Intra(modes) if self.is_key() => {
                let [above, left] = near.map(|unit| unit.map_or(Mode::Dc, |unit| unit.mode) as usize);
                let [luma, chroma] = intra(modes);
                sink.fixed_tree(&INTRA_MODE_TREE, &KEY_Y_MODE[above][left], luma);
                sink.fixed_tree(&INTRA_MODE_TREE, &KEY_UV_MODE[modes[0] as usize], chroma);
            }
            Prediction::Intra(modes) => {
                let group = usize::from(SIZE_GROUP[size as usize]);
                let [luma, chroma] = intra(modes);
                sink.tree(&INTRA_MODE_TREE, luma_mode(group), luma);
                sink.tree(&INTRA_MODE_TREE, chroma_mode(modes[0] as usize), chroma);
            }
            Prediction::Inter(motion) => {
                self.write_references(sink, place, motion.refs);
                let context = motion::inter_mode_context(self, place.0, place.1, size);
                sink.tree(
                    &INTER_MODE_TREE,
                    inter_mode(context),
                    index_in(&Mode::INTER, motion.mode),
                );
                let filter = interpolation(interpolation_context(near));
                sink.tree(&INTERPOLATION_TREE, filter, motion.interpolation as usize);
                if motion.mode == Mode::New {
                    for index in 0..motion.count() {
                        motion::write_vector(sink, motion.vectors[index], motion.best[index]);
                    }
                }
            }
        }
    }

    pub(super) fn write_block(&self, symbols: &mut Recorder, place: Place, size: BlockSize, leaf: &Leaf) {
        let choice = &leaf.choice;
        symbols.put(choice.skip, SKIP + self.skip_context(place));
        if !self.is_key() {
            self.write_is_inter(symbols, place, choice.is_inter());
        }
        if !choice.skip || !choice.is_inter() {
            self.write_transform(symbols, place, size, choice.transform);
        }
        self.write_prediction(symbols, place, size, choice.prediction);
        if choice.skip {
            return;
        }
        let mut edges = self.edges;
        let mut start = 0;
        for block in &leaf.blocks {
            let at = self.geometry(block.plane, place, size);
            let ([left, top], [width, height]) = (at.local(block.plane), at.visible());
            let units = block.size.units();
            let corner = [left + block.x, top + block.y];
            let context = edges.context(block.plane, corner[0], corner[1], units);
            let kind = Kind {
                size: block.size,
                transform: block.kind,
                is_chroma: block.plane > 0,
                is_inter: choice.is_inter(),
                more_bits: S::MORE_BITS,
            };
            coef::write_block(symbols, kind, &leaf.levels[start..block.end], context);
            let inside = [width - block.x, height - block.y];
            edges.set(block.plane, corner, [units; 2], inside, block.end > start);
            start = block.end;
        }
    }
}
