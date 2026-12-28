//! Prediction of blocks from other pictures.

use crate::{
    decoders::hevc::steps::{
        BlockSize, Fraction, PREDICTION_STRIDE, Target, interpolate_chroma, interpolate_luma, store_mean, store_one,
    },
    encoders::hevc::engine::{
        block::Block,
        frame::{CTB_LOG2, Frame},
        inter::{Motion, Mv, Pu},
        pixel::Pixel,
        reference::RefPlane,
    },
};

const LARGEST_SIDE: usize = 1 << CTB_LOG2;
/// Rows that the longest filter needs besides those of the block.
const MORE_ROWS: usize = 7;

/// Memory for one prediction, used again and again.
pub struct Scratch {
    /// The predictions from both lists before they are joined.
    parts: [Box<[i16]>; 2],
    /// Rows of the horizontal pass of a filter.
    rows: Box<[i16]>,
}

impl Scratch {
    pub fn new() -> Self {
        let room = |rows: usize| vec![0; rows * PREDICTION_STRIDE].into_boxed_slice();
        Self {
            parts: [room(LARGEST_SIDE), room(LARGEST_SIDE)],
            rows: room(LARGEST_SIDE + MORE_ROWS),
        }
    }
}

/// The three planes of a prediction, in rows without gaps.
#[derive(Clone)]
pub struct Prediction<S> {
    pub planes: [Vec<S>; 3],
}

impl<S: Pixel> Prediction<S> {
    pub fn new(width: usize, height: usize) -> Self {
        let area = width * height;
        Self {
            planes: [
                vec![S::default(); area],
                vec![S::default(); area / 4],
                vec![S::default(); area / 4],
            ],
        }
    }

    /// The samples of a block inside of `whole`, which this is the prediction of.
    pub fn part(&self, plane: usize, whole: Block, block: Block) -> Vec<S> {
        let (left, top) = (block.x - whole.x, block.y - whole.y);
        let side = 1 << block.log2_side;
        let mut samples = Vec::with_capacity(side * side);
        for row in self.planes[plane]
            .chunks_exact(1 << whole.log2_side)
            .skip(top)
            .take(side)
        {
            samples.extend_from_slice(&row[left..left + side]);
        }
        samples
    }
}

impl<S: Pixel> Frame<'_, S> {
    pub fn ref_plane(&self, list: usize, plane: usize) -> &RefPlane<S> {
        &self.refs[list].expect("the list has a reference")[plane]
    }

    /// Predicts one plane of a block into rows that are `stride` apart, exactly as a decoder does.
    pub fn predict_plane(&self, pu: Pu, plane: usize, motion: &Motion, target: &mut [S], stride: usize) {
        let mut scratch = self.scratch.borrow_mut();
        let Scratch { parts, rows } = &mut *scratch;
        let shift = usize::from(plane > 0);
        let size = BlockSize {
            width: pu.w >> shift,
            height: pu.h >> shift,
        };
        for (list, part) in parts.iter_mut().enumerate().filter(|&(list, _)| motion.used[list]) {
            let vector = motion.mv[list];
            // vectors count quarters of luma samples, which are eighths of chroma samples
            let whole_shift = 2 + shift;
            let fraction = vector.map(|part| (part & ((1 << whole_shift) - 1)) as usize);
            let fraction = Fraction {
                x: fraction[0],
                y: fraction[1],
            };
            let source = self.ref_plane(list, plane).source(
                (pu.x >> shift) as i32 + (vector[0] >> whole_shift),
                (pu.y >> shift) as i32 + (vector[1] >> whole_shift),
            );
            if plane == 0 {
                interpolate_luma(source, size, fraction, S::DEPTH, rows, part);
            } else {
                interpolate_chroma(source, size, fraction, S::DEPTH, rows, part);
            }
        }
        let target = Target {
            samples: target,
            stride,
            depth: S::DEPTH,
        };
        let [first, second] = parts;
        match motion.used {
            [true, true] => store_mean(target, size, first, second),
            [true, false] => store_one(target, size, first),
            _ => store_one(target, size, second),
        }
    }

    /// Luma of a block from one list alone.
    pub fn predict_one(&self, pu: Pu, list: usize, vector: Mv) -> Vec<S> {
        self.predict_inter_luma(pu, &Motion::uni(list, vector))
    }

    pub fn predict_inter_luma(&self, pu: Pu, motion: &Motion) -> Vec<S> {
        let mut samples = vec![S::default(); pu.w * pu.h];
        self.predict_plane(pu, 0, motion, &mut samples, pu.w);
        samples
    }

    pub fn predict_inter(&self, pu: Pu, motion: &Motion) -> Prediction<S> {
        self.predict_chroma(pu, motion, self.predict_inter_luma(pu, motion))
    }

    /// Adds the other planes to the luma that `motion` predicts.
    pub fn predict_chroma(&self, pu: Pu, motion: &Motion, luma: Vec<S>) -> Prediction<S> {
        let [cb, cr] = [1, 2].map(|plane| {
            let mut samples = vec![S::default(); luma.len() / 4];
            self.predict_plane(pu, plane, motion, &mut samples, pu.w / 2);
            samples
        });
        Prediction { planes: [luma, cb, cr] }
    }
}
