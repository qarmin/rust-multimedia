//! A whole frame: its header, its modes and vectors, and the partition of its tokens.

use crate::{
    decoders::vp8::{
        rebuilding::LumaMode,
        tables::{COEFF_PROBS, DEFAULT_VECTOR_PROBS, TokenProbs},
    },
    encoders::{
        common::bool_coder::BoolEncoder,
        vp8::{
            filter::filtered,
            intra::block_neighbours,
            macroblock::{
                Effort, FrameCoder, Macroblock, NO_MODES, Prediction, ReferenceBits, References, candidates,
                vectors_around,
            },
            modes::{ModeCounts, ModeProbabilities},
            motion::Motion,
            reference::Picture,
            residual::{Around, Edge, Quantizer, Steps},
            tokens::{self, Book, Counts, Kind, Levels, price, probability_of},
            vectors::{VectorBook, VectorCounts, VectorProbabilities},
        },
    },
};

/// Borders of the probabilities that prices are taken from, so that no kind of prediction is given up for good.
const LEAST_KEPT: u8 = 32;
const MOST_KEPT: u8 = 240;
const FIRST_INTRA_PROBABILITY: u8 = 16;
const FIRST_LAST_PROBABILITY: u8 = 200;
/// Level of the loop filter for each step of the quantiser that the first frame tries first.
const FILTER_STRENGTH: f32 = 0.8;
/// Squared error that a bit is worth, for a step of one; it grows with the square of the step.
const BIT_WORTH: f32 = 0.09;
/// Frame tag bits.
const NOT_KEY: u32 = 1;
const SHOWN: u32 = 1 << 4;
const PARTITION_SHIFT: u32 = 5;
const LARGEST_PARTITION: usize = (1 << 19) - 1;
const TAG_SIZE: usize = 3;
const START_CODE: [u8; 3] = [0x9D, 0x01, 0x2A];

/// What frames leave to the next one besides their samples, foremost probabilities.
#[derive(Clone)]
pub struct Habits {
    pub tokens: Box<TokenProbs>,
    modes: ModeProbabilities,
    vectors: VectorProbabilities,
    /// That a macroblock is predicted inside of the frame.
    intra: u8,
    /// That a macroblock refers to the last frame and not to the golden one.
    last: u8,
    /// Level of the loop filter for each step of the quantiser.
    filter: f32,
}

impl Habits {
    /// Before a key frame.
    pub fn new() -> Self {
        Self {
            tokens: Box::new(COEFF_PROBS),
            modes: ModeProbabilities::PREDICTED,
            vectors: DEFAULT_VECTOR_PROBS,
            intra: FIRST_INTRA_PROBABILITY,
            last: FIRST_LAST_PROBABILITY,
            filter: FILTER_STRENGTH,
        }
    }
}

#[derive(Clone, Copy)]
pub enum FrameKind<'a> {
    Key {
        width: u32,
        height: u32,
    },
    Predicted {
        references: References<'a>,
        becomes_golden: bool,
    },
}

/// None when a side is too long for the 14 bits it has.
fn size_bytes(width: u32, height: u32) -> Option<[u8; 4]> {
    const LARGEST_SIDE: u32 = (1 << 14) - 1;
    let [w0, w1, ..] = width.to_le_bytes();
    let [h0, h1, ..] = height.to_le_bytes();
    (width.max(height) <= LARGEST_SIDE).then_some([w0, w1, h0, h1])
}

fn write_header(bits: &mut BoolEncoder, quantizer: usize, filter_level: u8, kind: FrameKind<'_>) {
    const QUANTIZER_DELTAS: usize = 5;
    if matches!(kind, FrameKind::Key { .. }) {
        // the only colour space, and samples have to be clamped
        bits.literal(0, 2);
    }
    // no segments, the normal loop filter without sharpness and adjustments, one partition of tokens
    bits.flag(false);
    bits.flag(false);
    bits.literal(u32::from(filter_level), 6);
    bits.literal(0, 3);
    bits.flag(false);
    bits.literal(0, 2);
    bits.literal(quantizer as u32, 7);
    for _ in 0..QUANTIZER_DELTAS {
        bits.flag(false);
    }
    if let FrameKind::Predicted { becomes_golden, .. } = kind {
        // the alternate frame stays and so may the golden one, without anything copied to them and with plain signs
        bits.flag(becomes_golden);
        bits.flag(false);
        if !becomes_golden {
            bits.literal(0, 2);
        }
        bits.literal(0, 2);
        bits.literal(0, 2);
        // probabilities are kept for the next frame
        bits.flag(true);
    }
    // the frame is the reference of the next one, and probabilities of key frames are kept
    bits.flag(true);
}

pub struct Coded {
    pub data: Vec<u8>,
    /// What a decoder makes of it, in whole macroblocks.
    pub picture: Picture,
}

/// Codes a frame; `habits` are those that the frame before left and become those that this one leaves. None when a key frame suits
/// the picture better or when it does not fit into the format.
pub fn code(
    source: &Picture,
    kind: FrameKind<'_>,
    habits: &mut Habits,
    quantizer: usize,
    effort: Effort,
    threads: usize,
) -> Option<Coded> {
    let steps = Steps::new(quantizer);
    let step = steps.luma[1] as f32 / 2.0;
    let is_key = matches!(kind, FrameKind::Key { .. });
    let references = match kind {
        FrameKind::Key { .. } => None,
        FrameKind::Predicted { references, .. } => Some((references, ReferenceBits::new(habits.intra, habits.last))),
    };
    let coder = FrameCoder {
        vectors: VectorBook::new(&habits.vectors),
        source,
        references,
        modes: if is_key { &ModeProbabilities::KEY } else { &habits.modes },
        quantizer: Quantizer {
            book: Book::new(&habits.tokens),
            steps,
            lambda: step * step * BIT_WORTH,
        },
        effort,
    };
    let (blocks, picture) = coder.decide(threads)?;
    let columns = source.columns();

    let mut counts = Counts::new();
    each_residual(&blocks, columns, |levels, kind, context| {
        counts.add(levels, kind, context)
    });
    let (filter_level, picture) = filtered(source, &picture, &blocks, (step * habits.filter) as u8, is_key);
    habits.filter = f32::from(filter_level.max(1)) / step;
    let mut bits = BoolEncoder::new();
    write_header(&mut bits, quantizer, filter_level, kind);
    counts.update(&mut bits, &mut habits.tokens);
    write_blocks(&mut bits, &blocks, (columns, source.rows()), habits, is_key);
    let first = bits.finish();
    let mut tokens = BoolEncoder::new();
    each_residual(&blocks, columns, |levels, kind, context| {
        tokens::write(&mut tokens, &habits.tokens, levels, kind, context)
    });
    if first.len() > LARGEST_PARTITION {
        return None;
    }
    let tag = if is_key { SHOWN } else { SHOWN | NOT_KEY } | (first.len() as u32) << PARTITION_SHIFT;
    let mut out = tag.to_le_bytes()[..TAG_SIZE].to_vec();
    if let FrameKind::Key { width, height } = kind {
        out.extend(START_CODE);
        out.extend(size_bytes(width, height)?);
    }
    out.extend(first);
    out.extend(tokens.finish());
    let [luma, u, v] = picture.planes.each_ref().map(|plane| plane.samples.as_slice());
    let (width, height) = (picture.planes[0].width, picture.planes[0].height);
    Some(Coded {
        data: out,
        picture: Picture::new([luma, u, v], width, height),
    })
}

/// The rest of the first partition: probabilities of modes, and what every macroblock is predicted from.
fn write_blocks(
    bits: &mut BoolEncoder,
    blocks: &[Macroblock],
    size: (usize, usize),
    habits: &mut Habits,
    is_key: bool,
) {
    let (mut skips, mut moves, mut goldens) = ([0; 2], [0; 2], [0; 2]);
    let mut modes = ModeCounts::default();
    for block in blocks {
        skips[usize::from(block.residual.is_none())] += 1;
        match &block.prediction {
            Prediction::Moved { is_golden, .. } => {
                moves[1] += 1;
                goldens[usize::from(*is_golden)] += 1;
            }
            Prediction::Intra(intra) => {
                moves[0] += 1;
                modes.add(intra.luma, intra.chroma);
            }
        }
    }
    let skip_probability = probability_of(skips);
    bits.flag(true);
    bits.literal(u32::from(skip_probability), 8);
    // none refers to the alternate frame
    let (intra_probability, last_probability, golden_probability) =
        (probability_of(moves), probability_of(goldens), u8::MAX);
    if !is_key {
        for probability in [intra_probability, last_probability, golden_probability] {
            bits.literal(u32::from(probability), 8);
        }
        habits.intra = intra_probability.clamp(u8::MAX - MOST_KEPT, u8::MAX - LEAST_KEPT);
        habits.last = last_probability.clamp(LEAST_KEPT, MOST_KEPT);
        update_modes(bits, &modes.luma, &mut habits.modes.luma);
        update_modes(bits, &modes.chroma, &mut habits.modes.chroma);
        count_vectors(blocks, size).update(bits, &mut habits.vectors);
    }
    let modes = if is_key { ModeProbabilities::KEY } else { habits.modes };
    let put = &mut |bit, probability| bits.put(bit, probability);
    for (index, block) in blocks.iter().enumerate() {
        put(block.residual.is_none(), skip_probability);
        if !is_key {
            put(matches!(block.prediction, Prediction::Moved { .. }), intra_probability);
        }
        let place = (index % size.0, index / size.0);
        match &block.prediction {
            Prediction::Moved { motion, is_golden } => {
                put(*is_golden, last_probability);
                if *is_golden {
                    put(false, golden_probability);
                }
                let candidates = candidates(|index| &blocks[index], place, size);
                match motion {
                    Motion::Whole(vector) => candidates.write(*vector, &habits.vectors, put),
                    Motion::Split(split) => {
                        let around = vectors_around(|index| &blocks[index], place, size.0);
                        candidates.write_split(split, around.each_ref(), &habits.vectors, put);
                    }
                }
            }
            Prediction::Intra(intra) => {
                modes.write_luma(intra.luma, put);
                if intra.luma == LumaMode::Blocks {
                    let above = if place.1 > 0 {
                        blocks[index - size.0].modes()
                    } else {
                        &NO_MODES
                    };
                    let left = if place.0 > 0 {
                        blocks[index - 1].modes()
                    } else {
                        &NO_MODES
                    };
                    for (index, &mode) in intra.blocks.iter().enumerate() {
                        modes.write_block(mode, block_neighbours(&intra.blocks, [above, left], index), put);
                    }
                }
                modes.write_chroma(intra.chroma, put);
            }
        }
    }
}

fn count_vectors(blocks: &[Macroblock], size: (usize, usize)) -> VectorCounts {
    let mut counts = VectorCounts::default();
    for (index, block) in blocks.iter().enumerate() {
        let Prediction::Moved { motion, .. } = &block.prediction else {
            continue;
        };
        let place = (index % size.0, index / size.0);
        let candidates = candidates(|index| &blocks[index], place, size);
        match motion {
            Motion::Whole(vector) => counts.add_whole(&candidates, *vector),
            Motion::Split(split) => {
                counts.add_split(
                    &candidates,
                    split,
                    vectors_around(|index| &blocks[index], place, size.0).each_ref(),
                );
            }
        }
    }
    counts
}

/// Replaces all probabilities of a tree when that saves more bits than it costs.
fn update_modes<const N: usize>(bits: &mut BoolEncoder, counts: &[[u32; 2]; N], probabilities: &mut [u8; N]) {
    const VALUE_BITS: u32 = 8;
    let wanted = counts.map(probability_of);
    let size = |probabilities: &[u8; N]| -> f32 {
        let pairs = counts.iter().zip(probabilities);
        pairs
            .map(|(&[no, yes], &p)| no as f32 * price(p, false) + yes as f32 * price(p, true))
            .sum()
    };
    let is_better = size(probabilities) - size(&wanted) > (VALUE_BITS as usize * N) as f32;
    bits.flag(is_better);
    if is_better {
        for probability in wanted {
            bits.literal(u32::from(probability), VALUE_BITS);
        }
        *probabilities = wanted;
    }
}

fn each_residual(blocks: &[Macroblock], columns: usize, mut code: impl FnMut(&Levels, Kind, usize) -> bool) {
    let mut above = vec![Edge::default(); columns];
    for blocks in blocks.chunks(columns) {
        let mut left = Edge::default();
        for (above, block) in above.iter_mut().zip(blocks) {
            let mut around = Around { above: *above, left };
            block.visit(&mut around, &mut code);
            (*above, left) = (around.above, around.left);
        }
    }
}
