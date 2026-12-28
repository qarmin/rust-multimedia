//! The strength of the loop filter, found by trying.

use crate::{
    decoders::vp8::rebuilding::{Picture as Decoded, Strength, filter_picture},
    encoders::vp8::{macroblock::Macroblock, reference::Picture},
};

const LARGEST_LEVEL: u8 = 63;
const MOST_TRIALS: usize = 5;
/// Trials move by this part of the level.
const PART: u8 = 4;

/// The level with the least squared error, looked for from `start` on, and the picture filtered with it.
pub fn filtered(source: &Picture, picture: &Decoded, blocks: &[Macroblock], start: u8, is_key: bool) -> (u8, Decoded) {
    let attempt = |level: u8| {
        let mut picture = picture.clone();
        let strengths: Vec<Strength> = blocks
            .iter()
            .map(|block| Strength {
                level,
                inner: block.residual.is_some() || !block.has_second_luma(),
            })
            .collect();
        filter_picture(&mut picture, &strengths, source.columns(), false, 0, is_key);
        let error = source.squared_error(&picture);
        (error, level, picture)
    };
    let start = start.min(LARGEST_LEVEL);
    let mut best = attempt(start);
    let mut trials = 1;
    for is_up in [false, true] {
        while trials < MOST_TRIALS {
            let step = (best.1 / PART).max(1);
            let level = if is_up {
                (best.1 + step).min(LARGEST_LEVEL)
            } else {
                best.1.saturating_sub(step)
            };
            if level == best.1 {
                break;
            }
            let other = attempt(level);
            trials += 1;
            if other.0 >= best.0 {
                break;
            }
            best = other;
        }
        if best.1 != start {
            break;
        }
    }
    (best.1, best.2)
}
