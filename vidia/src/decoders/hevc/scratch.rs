//! Memory for single blocks, used again for each of them.

use crate::decoders::hevc::{
    format::Format,
    intra::{EDGE_LENGTH, Edge},
    palette::PaletteScratch,
};

/// Of the largest prediction block.
pub const LARGEST_BLOCK: usize = 64;
/// Samples around a block that interpolation needs in both directions, rounded up.
const MARGIN: usize = 8;
/// Of `Scratch::padded`, both between its rows and in their number.
pub const PADDED_SIDE: usize = LARGEST_BLOCK + 2 * MARGIN;
const TRANSFORM_PLACES: usize = 32 * 32;

pub struct Scratch<F: Format> {
    /// Coefficients and then the residual of a transform block.
    pub levels: Box<[F::Level; TRANSFORM_PLACES]>,
    /// Residual of the luma block, for the prediction of the chroma planes from it.
    pub luma_levels: Box<[F::Level; TRANSFORM_PLACES]>,
    /// Residuals of all planes until their colors are restored.
    pub colors: [Box<[F::Level; TRANSFORM_PLACES]>; 3],
    /// Predictions from both lists before they are joined.
    pub predictions: [Box<[F::Level]>; 2],
    /// Rows of the horizontal pass of an interpolation.
    pub rows: Box<[F::Level]>,
    /// A block of a reference with the samples that are outside of the picture.
    pub padded: Box<[F::Sample]>,
    pub edge: Edge<F::Sample>,
    pub palette: PaletteScratch,
}

impl<F: Format> Scratch<F> {
    pub fn new() -> Self {
        let predictions = || vec![F::Level::default(); LARGEST_BLOCK * LARGEST_BLOCK].into_boxed_slice();
        Self {
            levels: Box::new([F::Level::default(); TRANSFORM_PLACES]),
            luma_levels: Box::new([F::Level::default(); TRANSFORM_PLACES]),
            colors: std::array::from_fn(|_| Box::new([F::Level::default(); TRANSFORM_PLACES])),
            predictions: [predictions(), predictions()],
            rows: vec![F::Level::default(); LARGEST_BLOCK * PADDED_SIDE].into_boxed_slice(),
            padded: vec![F::Sample::default(); PADDED_SIDE * PADDED_SIDE].into_boxed_slice(),
            edge: Edge {
                line: [F::Sample::default(); EDGE_LENGTH],
            },
            palette: PaletteScratch::new(),
        }
    }
}
