//! Intra modes: whole blocks predicted from the samples around them (RFC 6386, section 12) and the modes as decisions of their trees
//! (sections 11 and 16).

use crate::{
    decoders::vp8::{
        rebuilding::{BlockMode, LumaMode},
        tables::{
            BPRED_MODE_PROBS, DEFAULT_UV_MODE_PROBS, DEFAULT_YMODE_PROBS, KEYFRAME_BPRED_MODE_PROBS,
            KEYFRAME_UV_MODE_PROBS, KEYFRAME_YMODE_PROBS,
        },
    },
    encoders::vp8::{
        canvas::{Edges, Square},
        tokens::price,
    },
};

/// The modes that luma and chroma share.
pub const WHOLE_MODES: [LumaMode; 4] = [
    LumaMode::Dc,
    LumaMode::Vertical,
    LumaMode::Horizontal,
    LumaMode::TrueMotion,
];
pub const BLOCK_MODES: [BlockMode; 10] = [
    BlockMode::Dc,
    BlockMode::TrueMotion,
    BlockMode::Vertical,
    BlockMode::Horizontal,
    BlockMode::DownLeft,
    BlockMode::DownRight,
    BlockMode::VerticalRight,
    BlockMode::VerticalLeft,
    BlockMode::HorizontalDown,
    BlockMode::HorizontalUp,
];
const LUMA_NODES: usize = 4;
const CHROMA_NODES: usize = 3;

/// `exists` tells whether there is a macroblock above and one to the left.
pub fn predict_whole<const N: usize>(mode: LumaMode, edges: &Edges<N>, exists: [bool; 2]) -> Square<N> {
    const EMPTY: u8 = 128;
    match mode {
        LumaMode::Dc | LumaMode::Blocks => {
            let sides = [&edges.above, &edges.left].into_iter().zip(exists);
            let (sum, count) = sides
                .filter(|(_, exists)| *exists)
                .flat_map(|(side, _)| side)
                .fold((0, 0), |(sum, count), &sample| (sum + u32::from(sample), count + 1));
            let mean = (sum + count / 2).checked_div(count);
            [[mean.map_or(EMPTY, |mean| mean as u8); N]; N]
        }
        LumaMode::Vertical => [edges.above; N],
        LumaMode::Horizontal => edges.left.map(|sample| [sample; N]),
        LumaMode::TrueMotion => edges.left.map(|left| {
            let difference = i16::from(left) - i16::from(edges.corner);
            edges
                .above
                .map(|above| (i16::from(above) + difference).clamp(0, 255) as u8)
        }),
    }
}

/// The mode that the neighbours of a macroblock predicted as a whole assume for its blocks.
pub const fn of_blocks(mode: LumaMode) -> BlockMode {
    match mode {
        LumaMode::Dc | LumaMode::Blocks => BlockMode::Dc,
        LumaMode::Vertical => BlockMode::Vertical,
        LumaMode::Horizontal => BlockMode::Horizontal,
        LumaMode::TrueMotion => BlockMode::TrueMotion,
    }
}

/// Decisions of a tree with the numbers of their probabilities.
type Path = &'static [(usize, bool)];

const fn luma_path(mode: LumaMode, is_key: bool) -> Path {
    if is_key {
        match mode {
            LumaMode::Blocks => &[(0, false)],
            LumaMode::Dc => &[(0, true), (1, false), (2, false)],
            LumaMode::Vertical => &[(0, true), (1, false), (2, true)],
            LumaMode::Horizontal => &[(0, true), (1, true), (3, false)],
            LumaMode::TrueMotion => &[(0, true), (1, true), (3, true)],
        }
    } else {
        match mode {
            LumaMode::Dc => &[(0, false)],
            LumaMode::Vertical => &[(0, true), (1, false), (2, false)],
            LumaMode::Horizontal => &[(0, true), (1, false), (2, true)],
            LumaMode::TrueMotion => &[(0, true), (1, true), (3, false)],
            LumaMode::Blocks => &[(0, true), (1, true), (3, true)],
        }
    }
}

const fn chroma_path(mode: LumaMode) -> Path {
    match mode {
        LumaMode::Dc | LumaMode::Blocks => &[(0, false)],
        LumaMode::Vertical => &[(0, true), (1, false)],
        LumaMode::Horizontal => &[(0, true), (1, true), (2, false)],
        LumaMode::TrueMotion => &[(0, true), (1, true), (2, true)],
    }
}

const fn block_path(mode: BlockMode) -> Path {
    match mode {
        BlockMode::Dc => &[(0, false)],
        BlockMode::TrueMotion => &[(0, true), (1, false)],
        BlockMode::Vertical => &[(0, true), (1, true), (2, false)],
        BlockMode::Horizontal => &[(0, true), (1, true), (2, true), (3, false), (4, false)],
        BlockMode::DownRight => &[(0, true), (1, true), (2, true), (3, false), (4, true), (5, false)],
        BlockMode::VerticalRight => &[(0, true), (1, true), (2, true), (3, false), (4, true), (5, true)],
        BlockMode::DownLeft => &[(0, true), (1, true), (2, true), (3, true), (6, false)],
        BlockMode::VerticalLeft => &[(0, true), (1, true), (2, true), (3, true), (6, true), (7, false)],
        BlockMode::HorizontalDown => &[
            (0, true),
            (1, true),
            (2, true),
            (3, true),
            (6, true),
            (7, true),
            (8, false),
        ],
        BlockMode::HorizontalUp => &[
            (0, true),
            (1, true),
            (2, true),
            (3, true),
            (6, true),
            (7, true),
            (8, true),
        ],
    }
}

/// How often the decisions about whole macroblocks went each way.
#[derive(Default)]
pub struct ModeCounts {
    pub luma: [[u32; 2]; LUMA_NODES],
    pub chroma: [[u32; 2]; CHROMA_NODES],
}

impl ModeCounts {
    pub fn add(&mut self, luma: LumaMode, chroma: LumaMode) {
        for &(node, bit) in luma_path(luma, false) {
            self.luma[node][usize::from(bit)] += 1;
        }
        for &(node, bit) in chroma_path(chroma) {
            self.chroma[node][usize::from(bit)] += 1;
        }
    }
}

/// The probabilities of intra modes in a frame.
#[derive(Clone, Copy)]
pub struct ModeProbabilities {
    is_key: bool,
    pub luma: [u8; LUMA_NODES],
    pub chroma: [u8; CHROMA_NODES],
}

impl ModeProbabilities {
    pub const KEY: Self = Self {
        is_key: true,
        luma: KEYFRAME_YMODE_PROBS,
        chroma: KEYFRAME_UV_MODE_PROBS,
    };
    /// Of the first frame behind a key frame.
    pub const PREDICTED: Self = Self {
        is_key: false,
        luma: DEFAULT_YMODE_PROBS,
        chroma: DEFAULT_UV_MODE_PROBS,
    };

    pub fn write_luma(self, mode: LumaMode, put: &mut impl FnMut(bool, u8)) {
        walk(luma_path(mode, self.is_key), &self.luma, put);
    }

    pub fn write_chroma(self, mode: LumaMode, put: &mut impl FnMut(bool, u8)) {
        walk(chroma_path(mode), &self.chroma, put);
    }

    /// Between blocks with the modes `above` and `left`, which matter only in key frames.
    pub fn write_block(self, mode: BlockMode, [above, left]: [BlockMode; 2], put: &mut impl FnMut(bool, u8)) {
        let probabilities = if self.is_key {
            &KEYFRAME_BPRED_MODE_PROBS[above as usize][left as usize]
        } else {
            &BPRED_MODE_PROBS
        };
        walk(block_path(mode), probabilities, put);
    }
}

fn walk(path: Path, probabilities: &[u8], put: &mut impl FnMut(bool, u8)) {
    for &(node, bit) in path {
        put(bit, probabilities[node]);
    }
}

/// Bits of what `write` puts out.
pub fn bits_of(write: impl FnOnce(&mut dyn FnMut(bool, u8))) -> f32 {
    let mut bits = 0.0;
    write(&mut |bit, probability| bits += price(probability, bit));
    bits
}
