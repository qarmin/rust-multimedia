//! The six blocks of a macroblock in 4:2:0.

use super::{
    motion::Vector,
    picture::{HALF_MB, MB, Picture, average},
};

pub const BLOCKS: usize = 6;
pub const LUMA_BLOCKS: usize = 4;

/// The samples of the blocks of a macroblock.
pub type Samples = [[[u8; 8]; 8]; BLOCKS];

/// Plane and place of a block.
pub const fn block_origin(block: usize, column: usize, row: usize) -> (usize, usize, usize) {
    if block < LUMA_BLOCKS {
        (0, column * MB + block % 2 * HALF_MB, row * MB + block / 2 * HALF_MB)
    } else {
        (block - LUMA_BLOCKS + 1, column * HALF_MB, row * HALF_MB)
    }
}

/// The prediction of a macroblock from one picture with a vector for each of the luma blocks and one for the chroma blocks.
pub fn predict(
    picture: &Picture,
    (column, row): (usize, usize),
    luma: [Vector; LUMA_BLOCKS],
    chroma: Vector,
    round_down: bool,
) -> Samples {
    std::array::from_fn(|block| {
        let (plane, x, y) = block_origin(block, column, row);
        let vector = if plane == 0 { luma[block] } else { chroma };
        picture.planes[plane].predict(x, y, vector, round_down)
    })
}

pub fn averaged(a: &Samples, b: &Samples) -> Samples {
    std::array::from_fn(|block| average(&a[block], &b[block]))
}

pub fn put_samples(picture: &mut Picture, (column, row): (usize, usize), samples: &Samples) {
    for (block, values) in samples.iter().enumerate() {
        let (plane, x, y) = block_origin(block, column, row);
        picture.planes[plane].put(x, y, values);
    }
}
