//! Macroblocks predicted from the past picture: their vectors and what is added to the prediction.

use super::{
    super::{
        block::{BLOCKS, LUMA_BLOCKS},
        compensation::{Precision, predict},
        motion::{Motion, MotionNeighbours, Vector},
        vop::block_place,
    },
    Version,
    options::Splits,
    picture::{Decoding, Fault, State},
    quarters,
    split::{Part, add_half, read_coded_halves},
};
use crate::decoders::common::blocks::{Block, picture::add_block, transform};

/// Vectors are kept within this many halves of a sample.
const VECTOR_LIMIT: i32 = 64;
const VECTOR_OFFSET: i32 = 32;

/// A macroblock predicted from the past picture.
pub(super) struct Inter {
    pub(super) motion: Motion,
    /// The vector points to another quarter of a sample to the right.
    pub(super) is_shifted: bool,
    pub(super) pattern: u8,
    pub(super) splits: Splits,
}

impl Inter {
    pub(super) const SKIPPED: Self = Self {
        motion: Motion::whole([0; 2]),
        is_shifted: false,
        pattern: 0,
        splits: Splits::All(Part::Whole),
    };
}

impl Decoding<'_> {
    /// How the blocks of a predicted macroblock are split.
    pub(super) fn splits(&mut self, pattern: u8) -> Splits {
        match self.options.as_ref().map(|options| options.splits) {
            None => Splits::All(Part::Whole),
            Some(Splits::ByMacroblock) if pattern != 0 => {
                if self.stream.bits.flag() {
                    Splits::ByBlock
                } else {
                    Splits::All(Part::read(&mut self.stream.bits))
                }
            }
            Some(splits) => splits,
        }
    }

    /// What the vector of a macroblock is predicted from.
    pub(super) fn chosen_vector(&mut self, neighbours: &MotionNeighbours) -> Vector {
        /// Parts of vectors that are farther apart let the macroblock choose one.
        const FAR: i32 = 8;
        let has_choice =
            (self.options.as_ref()).is_some_and(|options| options.chooses_vectors && !options.has_quarters);
        if let (true, Some(left), Some(above)) = (has_choice, &neighbours.left, &neighbours.above) {
            let (left, above) = (left.vectors[0], above.vectors[0]);
            if (0..2).any(|axis| (left[axis] - above[axis]).abs() >= FAR) {
                return if self.stream.bits.flag() { above } else { left };
            }
        }
        neighbours.predict(0, &[[0; 2]; LUMA_BLOCKS])
    }

    pub(super) fn vector(&mut self, predicted: Vector) -> Result<Vector, Fault> {
        const FAULT: Fault = "code of a motion vector";
        let bits = &mut self.stream.bits;
        let difference = if self.stream.version >= Version::Three {
            let codes = &self.tables.vectors[self.stream.header.vector_codes];
            let parts = codes.read(bits).ok_or(FAULT)?;
            let mut plain = || bits.read(6) as i32 - VECTOR_OFFSET;
            parts.map_or_else(|| [plain(), plain()], |parts| parts.map(i32::from))
        } else {
            let mut component = || self.tables.components.read(bits).map(i32::from).ok_or(FAULT);
            [component()?, component()?]
        };
        Ok(std::array::from_fn(|axis| match predicted[axis] + difference[axis] {
            sum if sum <= -VECTOR_LIMIT => sum + VECTOR_LIMIT,
            sum if sum >= VECTOR_LIMIT => sum - VECTOR_LIMIT,
            sum => sum,
        }))
    }

    pub(super) fn reconstruct(&mut self, state: &mut State, place: (usize, usize), inter: &Inter) -> Result<(), Fault> {
        let past = self.past.ok_or("picture without the one it is predicted from")?;
        if !self.has_samples {
            return (0..inter.pattern.count_ones()).try_for_each(|_| self.skip_block(inter.splits));
        }
        if self.options.as_ref().is_some_and(|options| options.has_quarters) {
            let vector = inter.motion.vectors[0];
            quarters::predict(
                past,
                vector,
                inter.is_shifted,
                self.rounds_down,
                place,
                &mut state.planes,
            );
        } else {
            let precision = Precision {
                quarter_sample: false,
                round_down: self.rounds_down,
            };
            predict(past, &inter.motion, precision, place, false, &mut state.planes);
        }
        for block in 0..BLOCKS {
            if inter.pattern >> (BLOCKS - 1 - block) & 1 != 0 {
                let mut samples = [0; 64];
                self.read_block(inter.splits, &mut samples)?;
                let (plane, at, step) = block_place(block, place, false);
                add_block(&mut state.planes[plane], at, step, &samples);
            }
        }
        Ok(())
    }

    pub(super) fn part(&mut self, splits: Splits) -> Part {
        match splits {
            Splits::All(part) => part,
            Splits::ByMacroblock | Splits::ByBlock => Part::read(&mut self.stream.bits),
        }
    }

    /// Reads the difference between a block and its prediction.
    pub(super) fn read_block(&mut self, splits: Splits, samples: &mut Block) -> Result<(), Fault> {
        let part = self.part(splits);
        let blocks = &self.tables.blocks;
        if part == Part::Whole {
            blocks.read_inter(&mut self.stream, part, samples)?;
            transform::inverse(samples);
            return Ok(());
        }
        for (half, is_coded) in read_coded_halves(&mut self.stream.bits).into_iter().enumerate() {
            if is_coded {
                let mut coefficients = [0; 64];
                blocks.read_inter(&mut self.stream, part, &mut coefficients)?;
                add_half(part, half > 0, &coefficients, samples);
            }
        }
        Ok(())
    }

    /// Reads the same only to see whether it is valid.
    pub(super) fn skip_block(&mut self, splits: Splits) -> Result<(), Fault> {
        let part = self.part(splits);
        let halves = if part == Part::Whole {
            [true, false]
        } else {
            read_coded_halves(&mut self.stream.bits)
        };
        let blocks = &self.tables.blocks;
        (halves.into_iter().filter(|&is_coded| is_coded)).try_for_each(|_| blocks.skip_inter(&mut self.stream, part))
    }
}

pub(super) fn neighbours(state: &State, (column, row): (usize, usize)) -> MotionNeighbours {
    let index = row * state.columns + column;
    let has_above = row > state.first_row;
    let above = |right: usize| {
        (has_above && column + right < state.columns).then(|| state.motions[index - state.columns + right])
    };
    MotionNeighbours {
        left: (column > 0).then(|| state.motions[index - 1]),
        above: above(0),
        above_right: above(1),
    }
}
