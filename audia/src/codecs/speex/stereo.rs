//! Intensity stereo: two levels for one sound.

use alloc::vec::Vec;

use crate::bits::BitReader;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

#[derive(Debug, Clone)]
pub(super) struct Stereo {
    /// Where the levels go.
    targets: [f32; 2],
    levels: [f32; 2],
}

impl Default for Stereo {
    fn default() -> Self {
        Self {
            targets: [1.0; 2],
            levels: [1.0; 2],
        }
    }
}

impl Stereo {
    pub(super) const BITS: u32 = 8;

    pub(super) fn read(&mut self, reader: &mut BitReader<'_>) {
        /// Energy of the mean of both channels next to the sum of theirs.
        const LIKENESS: [f32; 4] = [0.25, 0.315, 0.397, 0.5];
        let is_right_louder = reader.bit();
        let steps = 0.25 * reader.bits(5) as f32;
        let balance = if is_right_louder { -steps } else { steps }.exp();
        let likeness = LIKENESS.get(reader.bits(2) as usize).copied().unwrap_or(0.5);
        let right = (likeness * (1.0 + balance)).sqrt().recip();
        self.targets = [balance.sqrt() * right, right];
    }

    /// Splits a frame. The levels move from its end to its start, as in libspeex.
    pub(super) fn split(&mut self, frame: &[f32], left: &mut Vec<f32>, right: &mut Vec<f32>) {
        let start = left.len();
        left.extend_from_slice(frame);
        right.extend_from_slice(frame);
        let new = |channel: &mut Vec<f32>, level: &mut f32, target: f32| {
            for sample in channel.iter_mut().skip(start).rev() {
                *level = 0.98 * *level + 0.02 * target;
                *sample *= *level;
            }
        };
        let [left_level, right_level] = &mut self.levels;
        new(left, left_level, self.targets[0]);
        new(right, right_level, self.targets[1]);
    }
}
