//! Motion vectors: their prediction, differences and what macroblocks remember of them.

use super::header::Layer;
use crate::decoders::common::blocks::bits::{BitReader, CodeTable};

/// Horizontal and vertical part, in halves or quarters of a sample.
pub(super) type Vector = [i32; 2];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Shape {
    /// One vector for the macroblock.
    #[default]
    Whole,
    /// One vector for each 8x8 block.
    Quarters,
    /// One vector for the lines of each field, taken from the lower field of the reference where the flag is set.
    Fields([bool; 2]),
}

/// Vectors of a macroblock in one direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Motion {
    pub(super) shape: Shape,
    /// The same four times for a whole macroblock; for fields the first two count.
    pub(super) vectors: [Vector; 4],
}

impl Motion {
    pub(super) const fn whole(vector: Vector) -> Self {
        Self {
            shape: Shape::Whole,
            vectors: [vector; 4],
        }
    }

    /// Vector of a block as neighbours use it for their prediction.
    fn of_block(&self, block: usize) -> Vector {
        match self.shape {
            Shape::Whole | Shape::Quarters => self.vectors[block],
            Shape::Fields(_) => {
                let [top, bottom, ..] = self.vectors;
                let sum = top[0] + bottom[0];
                [(sum >> 1) | (sum & 1), top[1] + bottom[1]]
            }
        }
    }
}

/// Macroblocks around the current one; `None` outside the picture or the video packet.
pub(super) struct MotionNeighbours {
    pub(super) left: Option<Motion>,
    pub(super) above: Option<Motion>,
    pub(super) above_right: Option<Motion>,
}

const fn median(a: i32, b: i32, c: i32) -> i32 {
    let (low, high) = if a < b { (a, b) } else { (b, a) };
    if c < low {
        low
    } else if c > high {
        high
    } else {
        c
    }
}

impl MotionNeighbours {
    /// Prediction for a block from the vectors around it, `own` being those before it in the same macroblock.
    pub(super) fn predict(&self, block: usize, own: &[Vector; 4]) -> Vector {
        let of = |motion: Option<Motion>, block: usize| motion.map(|motion| motion.of_block(block));
        let candidates = match block {
            0 => [of(self.left, 1), of(self.above, 2), of(self.above_right, 2)],
            1 => [Some(own[0]), of(self.above, 3), of(self.above_right, 2)],
            2 => [of(self.left, 3), Some(own[0]), Some(own[1])],
            _ => [Some(own[2]), Some(own[0]), Some(own[1])],
        };
        let mut known = candidates.iter().flatten();
        if let (Some(&only), None) = (known.next(), known.next()) {
            return only;
        }
        let [a, b, c] = candidates.map(Option::unwrap_or_default);
        [median(a[0], b[0], c[0]), median(a[1], b[1], c[1])]
    }
}

pub(super) struct VectorReader {
    codes: CodeTable<i8>,
}

impl VectorReader {
    pub(super) fn new() -> Self {
        Self {
            codes: CodeTable::new(super::tables::VECTOR_DIFFERENCES),
        }
    }

    /// A difference as H.263 codes it.
    #[cfg(feature = "h263")]
    pub(super) fn difference(&self, bits: &mut BitReader<'_>) -> Result<i32, &'static str> {
        self.codes.read(bits).map(i32::from).ok_or("code of a motion vector")
    }

    fn component(&self, bits: &mut BitReader<'_>, predicted: i32, range: u32) -> Result<i32, &'static str> {
        let code = i32::from(self.codes.read(bits).ok_or("code of a motion vector")?);
        let shift = range - 1;
        let difference = if shift == 0 || code == 0 {
            code
        } else {
            let rest = bits.read(shift) as i32;
            (((code.abs() - 1) << shift) + rest + 1) * code.signum()
        };
        let limit = 32 << shift;
        let sum = predicted + difference;
        Ok((sum + limit).rem_euclid(2 * limit) - limit)
    }

    pub(super) fn read(&self, bits: &mut BitReader<'_>, predicted: Vector, range: u32) -> Result<Vector, &'static str> {
        let x = self.component(bits, predicted[0], range)?;
        Ok([x, self.component(bits, predicted[1], range)?])
    }
}

/// Time between pictures, in ticks and in fields.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Distances {
    /// From the past reference to this picture and to the future reference.
    pub(super) frames: [i32; 2],
    pub(super) fields: [i32; 2],
    pub(super) top_field_first: bool,
}

/// Forward and backward vector of the direct mode for a vector of the future reference.
fn direct_vectors(vector: Vector, difference: Vector, [to_this, to_future]: [i32; 2]) -> [Vector; 2] {
    let to_future = if to_future == 0 { 1 } else { to_future };
    let forward: Vector = std::array::from_fn(|axis| vector[axis] * to_this / to_future + difference[axis]);
    let backward = std::array::from_fn(|axis| {
        if difference[axis] == 0 {
            vector[axis] * (to_this - to_future) / to_future
        } else {
            forward[axis] - vector[axis]
        }
    });
    [forward, backward]
}

impl Distances {
    /// Both motions of a macroblock in direct mode, from the one of the future reference in the same place.
    pub(super) fn direct(&self, future: &Motion, difference: Vector, layer: &Layer) -> [Motion; 2] {
        let mut motions = [*future; 2];
        let mut set = |block: usize, distances: [i32; 2]| {
            let [forward, backward] = direct_vectors(future.vectors[block], difference, distances);
            motions[0].vectors[block] = forward;
            motions[1].vectors[block] = backward;
        };
        if let Shape::Fields(from_bottom) = future.shape {
            for (field, is_bottom) in from_bottom.into_iter().enumerate() {
                let later = field as i32 - i32::from(is_bottom);
                let later = if self.top_field_first { later } else { -later };
                set(field, self.fields.map(|distance| distance + later));
            }
            motions[1].shape = Shape::Fields([false, true]);
        } else {
            (0..4).for_each(|block| set(block, self.frames));
            // interpolation at quarters depends on the size of the block
            if layer.quarter_sample {
                for motion in &mut motions {
                    motion.shape = Shape::Quarters;
                }
            }
        }
        motions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_known_neighbour_is_the_prediction() {
        let motion = Motion::whole([4, -6]);
        let neighbours = MotionNeighbours {
            left: Some(motion),
            above: None,
            above_right: None,
        };
        assert_eq!(neighbours.predict(0, &[[0; 2]; 4]), [4, -6]);
        let neighbours = MotionNeighbours {
            above: Some(motion),
            ..neighbours
        };
        assert_eq!(neighbours.predict(0, &[[0; 2]; 4]), [4, -6]);
    }

    #[test]
    fn vectors_wrap_around() {
        let reader = VectorReader::new();
        // code 1 is a difference of -1, code 010 one of 1
        let mut bits = BitReader::new(&[0b0100_1000]);
        assert_eq!(reader.read(&mut bits, [31, 0], 1), Ok([-32, 1]));
    }

    #[test]
    fn direct_vectors_divide_the_way() {
        assert_eq!(direct_vectors([9, -9], [0, 1], [1, 3]), [[3, -2], [-6, 7]]);
    }
}
