//! Modes and motion vectors of macroblocks, RFC 6386 sections 10, 11, 16 and 17.

use super::{
    bits::Decisions,
    header::{Context, FrameHeader},
    picture::LUMA_SIZE,
    tables::{
        BPRED_MODE_PROBS, KEYFRAME_BPRED_MODE_PROBS, KEYFRAME_UV_MODE_PROBS, KEYFRAME_YMODE_PROBS, MODE_CONTEXTS,
        SPLIT_COUNTS, SPLIT_LAYOUTS, SPLIT_PROBS, SUB_VECTOR_PROBS, VECTOR_PROB_COUNT,
    },
};
use crate::decoders::common::bool_encoder::BoolEncoder;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BlockMode {
    #[default]
    Dc,
    TrueMotion,
    Vertical,
    Horizontal,
    DownLeft,
    DownRight,
    VerticalRight,
    VerticalLeft,
    HorizontalDown,
    HorizontalUp,
}

/// How a macroblock is predicted as a whole; chroma knows the same ways except the last.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LumaMode {
    #[default]
    Dc,
    Vertical,
    Horizontal,
    TrueMotion,
    /// Every 4x4 block has its own mode.
    Blocks,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Reference {
    #[default]
    Intra,
    Last,
    Golden,
    Alternate,
}

/// In eighths of a luma sample, always even.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Vector {
    pub(super) row: i16,
    pub(super) column: i16,
}

impl Vector {
    const ZERO: Self = Self { row: 0, column: 0 };

    const fn flipped(self, flip: bool) -> Self {
        if flip {
            Self {
                row: self.row.wrapping_neg(),
                column: self.column.wrapping_neg(),
            }
        } else {
            self
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Macroblock {
    pub(super) segment: u8,
    pub(super) skip: bool,
    pub(super) reference: Reference,
    pub(super) luma: LumaMode,
    pub(super) chroma: LumaMode,
    pub(super) blocks: [BlockMode; 16],
    /// One for each 4x4 block, zero in intra macroblocks.
    pub(super) vectors: [Vector; 16],
    pub(super) is_split: bool,
    pub(super) is_zero_mode: bool,
}

impl Macroblock {
    pub(super) fn has_second_luma_transform(&self) -> bool {
        self.luma != LumaMode::Blocks && !self.is_split
    }

    /// Vector that neighbours see for the whole macroblock.
    pub(super) fn vector(&self) -> Vector {
        self.vectors[15]
    }

    /// Index into the loop filter's adjustments by mode.
    pub(super) fn filter_mode_delta(&self) -> Option<usize> {
        match self.reference {
            Reference::Intra => (self.luma == LumaMode::Blocks).then_some(0),
            _ if self.is_split => Some(3),
            _ if self.is_zero_mode => Some(1),
            _ => Some(2),
        }
    }
}

/// The macroblocks around the current one. Outside the picture they are intra coded with [`BlockMode::Dc`].
pub(super) struct Neighbours<'a> {
    pub(super) above: &'a Macroblock,
    pub(super) left: &'a Macroblock,
    pub(super) above_left: &'a Macroblock,
}

/// Position in the picture in macroblocks.
#[derive(Debug, Clone, Copy)]
pub(super) struct Place {
    pub(super) column: usize,
    pub(super) row: usize,
    pub(super) columns: usize,
    pub(super) rows: usize,
}

impl Place {
    /// The macroblock of another picture that a vector points to, or the one next to it.
    pub(super) fn pointed_to(self, vector: Vector) -> usize {
        const SIZE: isize = 16 << 3;
        let moved = |position: usize, vector: i16, count: usize| {
            let blocks = (isize::from(vector) + SIZE / 2).div_euclid(SIZE);
            position.saturating_add_signed(blocks).min(count.saturating_sub(1))
        };
        moved(self.row, vector.row, self.rows) * self.columns + moved(self.column, vector.column, self.columns)
    }

    /// The first one of a picture of this size in samples.
    pub(super) const fn first((width, height): (u32, u32)) -> Self {
        Self {
            column: 0,
            row: 0,
            columns: width.div_ceil(LUMA_SIZE as u32) as usize,
            rows: height.div_ceil(LUMA_SIZE as u32) as usize,
        }
    }

    /// Of the macroblocks in the picture.
    pub(super) const fn count(self) -> usize {
        self.columns * self.rows
    }

    /// Keeps a vector from pointing more than a macroblock out of the picture.
    fn clamp(self, vector: Vector) -> Vector {
        /// A macroblock in eighths of a sample.
        const SIZE: i32 = 16 << 3;
        let limit = |value: i16, position: usize, count: usize| {
            let low = -(position as i32 + 1) * SIZE;
            let high = (count - position) as i32 * SIZE;
            i32::from(value).clamp(low, high) as i16
        };
        Vector {
            row: limit(vector.row, self.row, self.rows),
            column: limit(vector.column, self.column, self.columns),
        }
    }
}

impl Macroblock {
    pub(super) fn read(
        bits: &mut impl Decisions,
        context: &Context,
        header: &FrameHeader,
        is_key: bool,
        old_segment: u8,
        neighbours: &Neighbours<'_>,
        place: Place,
    ) -> Self {
        let mut block = Self {
            segment: read_segment(bits, context, old_segment),
            ..Self::default()
        };
        block.skip = header
            .skip_probability
            .is_some_and(|probability| bits.bool(probability));
        block.read_prediction(bits, context, header, is_key, neighbours, place);
        block
    }

    /// What follows the segment and whether there are coefficients.
    pub(super) fn read_prediction(
        &mut self,
        bits: &mut impl Decisions,
        context: &Context,
        header: &FrameHeader,
        is_key: bool,
        neighbours: &Neighbours<'_>,
        place: Place,
    ) {
        if is_key {
            self.read_key_modes(bits, neighbours);
        } else if bits.bool(header.inter_probability) {
            self.reference = match bits.bool(header.last_probability) {
                false => Reference::Last,
                true if bits.bool(header.golden_probability) => Reference::Alternate,
                true => Reference::Golden,
            };
            self.read_vectors(bits, context, neighbours, place);
        } else {
            self.read_intra_modes(bits, context);
        }
    }

    fn read_key_modes(&mut self, bits: &mut impl Decisions, neighbours: &Neighbours<'_>) {
        let [is_whole, direction, vertical, horizontal] = KEYFRAME_YMODE_PROBS;
        self.luma = if !bits.bool(is_whole) {
            LumaMode::Blocks
        } else if !bits.bool(direction) {
            if bits.bool(vertical) {
                LumaMode::Vertical
            } else {
                LumaMode::Dc
            }
        } else if bits.bool(horizontal) {
            LumaMode::TrueMotion
        } else {
            LumaMode::Horizontal
        };
        self.fill_blocks();
        if self.luma == LumaMode::Blocks {
            for index in 0..16 {
                let above = if index < 4 {
                    neighbours.above.blocks[index + 12]
                } else {
                    self.blocks[index - 4]
                };
                let left = if index % 4 == 0 {
                    neighbours.left.blocks[index + 3]
                } else {
                    self.blocks[index - 1]
                };
                let probabilities = &KEYFRAME_BPRED_MODE_PROBS[above as usize][left as usize];
                self.blocks[index] = read_block_mode(bits, probabilities);
            }
        }
        self.chroma = read_chroma_mode(bits, KEYFRAME_UV_MODE_PROBS);
    }

    fn read_intra_modes(&mut self, bits: &mut impl Decisions, context: &Context) {
        let [is_other, direction, horizontal, blocks] = context.entropy.luma_modes;
        self.luma = if !bits.bool(is_other) {
            LumaMode::Dc
        } else if !bits.bool(direction) {
            if bits.bool(horizontal) {
                LumaMode::Horizontal
            } else {
                LumaMode::Vertical
            }
        } else if bits.bool(blocks) {
            LumaMode::Blocks
        } else {
            LumaMode::TrueMotion
        };
        self.fill_blocks();
        if self.luma == LumaMode::Blocks {
            self.blocks = std::array::from_fn(|_| read_block_mode(bits, &BPRED_MODE_PROBS));
        }
        self.chroma = read_chroma_mode(bits, context.entropy.chroma_modes);
    }

    /// The modes neighbours assume for the blocks of a macroblock that is predicted as a whole.
    fn fill_blocks(&mut self) {
        self.blocks = [match self.luma {
            LumaMode::Dc | LumaMode::Blocks => BlockMode::Dc,
            LumaMode::Vertical => BlockMode::Vertical,
            LumaMode::Horizontal => BlockMode::Horizontal,
            LumaMode::TrueMotion => BlockMode::TrueMotion,
        }; 16];
    }

    fn read_vectors(
        &mut self,
        bits: &mut impl Decisions,
        context: &Context,
        neighbours: &Neighbours<'_>,
        place: Place,
    ) {
        let near = NearVectors::find(neighbours, self.reference, context.sign_bias);
        let probability = |index: usize| MODE_CONTEXTS[near.counts[index]][index];
        let vectors = &context.entropy.vectors;
        let best = place.clamp(near.best);
        let vector = if !bits.bool(probability(0)) {
            self.is_zero_mode = true;
            Vector::ZERO
        } else if !bits.bool(probability(1)) {
            place.clamp(near.nearest)
        } else if !bits.bool(probability(2)) {
            place.clamp(near.near)
        } else if !bits.bool(probability(3)) {
            read_vector(bits, vectors, best)
        } else {
            self.is_split = true;
            self.read_split(bits, vectors, neighbours, best);
            return;
        };
        self.vectors = [vector; 16];
    }

    /// Writes a macroblock that repeats the last picture, or one that goes on with what is around it in a key frame. `bits` are behind the
    /// decision about coefficients.
    pub(super) fn write_plain(
        bits: &mut BoolEncoder,
        context: &Context,
        header: &FrameHeader,
        is_key: bool,
        neighbours: &Neighbours<'_>,
    ) -> Self {
        let mut block = Self {
            skip: true,
            ..Self::default()
        };
        if is_key {
            let [is_whole, direction, vertical, _] = KEYFRAME_YMODE_PROBS;
            bits.put(true, is_whole);
            bits.put(false, direction);
            bits.put(false, vertical);
            let [is_other, ..] = KEYFRAME_UV_MODE_PROBS;
            bits.put(false, is_other);
        } else {
            block.reference = Reference::Last;
            block.is_zero_mode = true;
            bits.put(true, header.inter_probability);
            bits.put(false, header.last_probability);
            let near = NearVectors::find(neighbours, block.reference, context.sign_bias);
            bits.put(false, MODE_CONTEXTS[near.counts[0]][0]);
        }
        block
    }

    fn read_split(
        &mut self,
        bits: &mut impl Decisions,
        probabilities: &[[u8; VECTOR_PROB_COUNT]; 2],
        neighbours: &Neighbours<'_>,
        best: Vector,
    ) {
        let [is_larger, is_half, is_side_by_side] = SPLIT_PROBS;
        let layout = if !bits.bool(is_larger) {
            3
        } else if !bits.bool(is_half) {
            2
        } else {
            usize::from(bits.bool(is_side_by_side))
        };
        let parts = &SPLIT_LAYOUTS[layout];
        for part in 0..SPLIT_COUNTS[layout] {
            let first = parts.iter().position(|&of_block| of_block == part).unwrap_or(0);
            let left = if first % 4 == 0 {
                neighbours.left.vectors[first + 3]
            } else {
                self.vectors[first - 1]
            };
            let above = if first < 4 {
                neighbours.above.vectors[first + 12]
            } else {
                self.vectors[first - 4]
            };
            let context = match (left == Vector::ZERO, above == Vector::ZERO) {
                _ if left == above => 3 + usize::from(above == Vector::ZERO),
                (_, true) => 2,
                (true, false) => 1,
                (false, false) => 0,
            };
            let [is_not_left, is_not_above, is_new] = SUB_VECTOR_PROBS[context];
            let vector = if !bits.bool(is_not_left) {
                left
            } else if !bits.bool(is_not_above) {
                above
            } else if !bits.bool(is_new) {
                Vector::ZERO
            } else {
                read_vector(bits, probabilities, best)
            };
            for (slot, _) in self
                .vectors
                .iter_mut()
                .zip(parts)
                .filter(|(_, of_block)| **of_block == part)
            {
                *slot = vector;
            }
        }
    }
}

pub(super) fn read_segment(bits: &mut impl Decisions, context: &Context, old_segment: u8) -> u8 {
    if !context.segmentation.update_map {
        return old_segment;
    }
    let [first, low, high] = context.segmentation.tree;
    if bits.bool(first) {
        2 + u8::from(bits.bool(high))
    } else {
        u8::from(bits.bool(low))
    }
}

/// The other way round.
pub(super) fn write_segment(bits: &mut BoolEncoder, context: &Context, segment: u8) {
    if context.segmentation.update_map {
        let [first, low, high] = context.segmentation.tree;
        let is_high = segment >= 2;
        bits.put(is_high, first);
        bits.put(segment % 2 == 1, if is_high { high } else { low });
    }
}

fn read_block_mode(bits: &mut impl Decisions, probabilities: &[u8; 9]) -> BlockMode {
    let mut bit = |index: usize| bits.bool(probabilities[index]);
    if !bit(0) {
        BlockMode::Dc
    } else if !bit(1) {
        BlockMode::TrueMotion
    } else if !bit(2) {
        BlockMode::Vertical
    } else if !bit(3) {
        if !bit(4) {
            BlockMode::Horizontal
        } else if bit(5) {
            BlockMode::VerticalRight
        } else {
            BlockMode::DownRight
        }
    } else if !bit(6) {
        BlockMode::DownLeft
    } else if !bit(7) {
        BlockMode::VerticalLeft
    } else if bit(8) {
        BlockMode::HorizontalUp
    } else {
        BlockMode::HorizontalDown
    }
}

fn read_chroma_mode(bits: &mut impl Decisions, [is_other, is_horizontal, is_true_motion]: [u8; 3]) -> LumaMode {
    if !bits.bool(is_other) {
        LumaMode::Dc
    } else if !bits.bool(is_horizontal) {
        LumaMode::Vertical
    } else if bits.bool(is_true_motion) {
        LumaMode::TrueMotion
    } else {
        LumaMode::Horizontal
    }
}

/// Candidates from the neighbours, section 18.3 (`vp8_find_near_mvs` in the reference decoder).
struct NearVectors {
    best: Vector,
    nearest: Vector,
    near: Vector,
    /// Weights that select the probabilities of the mode.
    counts: [usize; 4],
}

impl NearVectors {
    fn find(neighbours: &Neighbours<'_>, reference: Reference, sign_bias: [bool; 2]) -> Self {
        const WEIGHTS: [usize; 3] = [2, 2, 1];
        let is_flipped = |reference| match reference {
            Reference::Golden => sign_bias[0],
            Reference::Alternate => sign_bias[1],
            Reference::Intra | Reference::Last => false,
        };
        let around = [neighbours.above, neighbours.left, neighbours.above_left];
        let mut found = [Vector::ZERO; 4];
        let mut counts = [0; 4];
        let mut last = 0;
        for (block, weight) in around.into_iter().zip(WEIGHTS) {
            if block.reference == Reference::Intra {
                continue;
            }
            if block.vector() == Vector::ZERO {
                counts[0] += weight;
                continue;
            }
            let vector = block
                .vector()
                .flipped(is_flipped(block.reference) != is_flipped(reference));
            if last == 0 || vector != found[last] {
                last += 1;
                found[last] = vector;
            }
            counts[last] += weight;
        }
        // three different vectors, of which the last equals the first
        if counts[3] > 0 && found[3] == found[1] {
            counts[1] += 1;
        }
        counts[3] = around
            .into_iter()
            .zip(WEIGHTS)
            .filter(|(block, _)| block.is_split)
            .map(|(_, weight)| weight)
            .sum();
        if counts[2] > counts[1] {
            counts.swap(1, 2);
            found.swap(1, 2);
        }
        if counts[1] >= counts[0] {
            found[0] = found[1];
        }
        let [best, nearest, near, _] = found;
        Self {
            best,
            nearest,
            near,
            counts,
        }
    }
}

fn read_vector(bits: &mut impl Decisions, probabilities: &[[u8; VECTOR_PROB_COUNT]; 2], base: Vector) -> Vector {
    let [rows, columns] = probabilities;
    let row = read_vector_component(bits, rows);
    let column = read_vector_component(bits, columns);
    Vector {
        row: base.row.wrapping_add(row * 2),
        column: base.column.wrapping_add(column * 2),
    }
}

fn read_vector_component(bits: &mut impl Decisions, probabilities: &[u8; VECTOR_PROB_COUNT]) -> i16 {
    const LONG_BITS: usize = 10;
    let [is_long, sign, rest @ ..] = probabilities;
    let (short, long) = rest.split_at(7);
    let magnitude = if bits.bool(*is_long) {
        let mut value = 0;
        for index in (0..3).chain((4..LONG_BITS).rev()) {
            value |= i16::from(bits.bool(long[index])) << index;
        }
        // a value without higher bits would have been coded as a short one
        if value <= 0xF || bits.bool(long[3]) {
            value |= 1 << 3;
        }
        value
    } else {
        let high = usize::from(bits.bool(short[0]));
        let middle = usize::from(bits.bool(short[1 + 3 * high]));
        let low = usize::from(bits.bool(short[2 + 3 * high + middle]));
        (high << 2 | middle << 1 | low) as i16
    };
    if magnitude != 0 && bits.bool(*sign) {
        -magnitude
    } else {
        magnitude
    }
}
