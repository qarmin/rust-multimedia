//! What the encoders made of 8x8 cosine transforms and half sample motion (MPEG-2 and MPEG-4 Part 2) have in common.

mod bits;
mod levels;
mod macroblock;
mod motion;
mod picture;
mod stream;
mod transform;

pub use bits::BitWriter;
pub use levels::{Event, LevelCoding, choose_levels};
pub use macroblock::{BLOCKS, LUMA_BLOCKS, Samples, averaged, block_origin, predict, put_samples};
pub use motion::{Area, Reach, Seeker, Vector, deviation, vector_bits, wrapped};
pub use picture::{HALF_MB, MB, Picture, average, sad};
pub use stream::{Kind, Movement, PictureCoder, Reference, Stream, Task};
pub use transform::{forward, inverse};

/// Levels, coefficients or differences of 8x8 samples, row after row.
pub type Block = [i32; 64];

/// The samples as numbers, for an intra block.
pub fn numbers(samples: &[[u8; 8]; 8]) -> Block {
    std::array::from_fn(|index| i32::from(samples[index / 8][index % 8]))
}

/// What a prediction misses.
pub fn difference(samples: &[[u8; 8]; 8], prediction: &[[u8; 8]; 8]) -> Block {
    std::array::from_fn(|index| i32::from(samples[index / 8][index % 8]) - i32::from(prediction[index / 8][index % 8]))
}

/// The samples that a decoder shows.
pub fn rebuild(prediction: &[[u8; 8]; 8], residual: &Block) -> [[u8; 8]; 8] {
    std::array::from_fn(|y| {
        std::array::from_fn(|x| (i32::from(prediction[y][x]) + residual[y * 8 + x]).clamp(0, 255) as u8)
    })
}

pub const NO_PREDICTION: [[u8; 8]; 8] = [[0; 8]; 8];
