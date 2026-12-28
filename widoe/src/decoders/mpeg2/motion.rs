//! Motion vectors and prediction from fields and frames.

use super::header::{Kind, Picture, Sequence};
use crate::decoders::common::{
    blocks::{
        bits::{BitReader, CodeTable},
        picture::{HalfSamples, Lines, MACROBLOCK, Plane, Target, predict_half},
    },
    media::Chroma,
};

/// Horizontal and vertical part in half samples.
pub(super) type Vector = [i32; 2];
pub(super) type Planes = [Plane; 3];

/// How the vectors of a macroblock are meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shape {
    /// One vector for all lines of the picture, be it a frame or a field.
    Whole,
    /// In a frame: one vector for the lines of each field.
    Fields,
    /// In a field: one vector for the upper and one for the lower half.
    Halves,
    /// Dual prime: one vector and a small difference to that of the other field, whose mean counts.
    Dual,
}

/// Vectors of a macroblock in one direction.
#[derive(Clone, Copy, Debug)]
pub(super) struct Motion {
    pub(super) shape: Shape,
    pub(super) vectors: [Vector; 2],
    /// Whether they point into the lower field.
    pub(super) from_bottom: [bool; 2],
    /// Difference of dual prime.
    pub(super) difference: Vector,
}

impl Motion {
    pub(super) const fn whole(vector: Vector, from_bottom: bool) -> Self {
        Self {
            shape: Shape::Whole,
            vectors: [vector; 2],
            from_bottom: [from_bottom; 2],
            difference: [0; 2],
        }
    }
}

pub(super) struct VectorReader {
    codes: CodeTable<i8>,
}

/// What a vector is predicted from: the last ones, for both vectors of a macroblock.
pub(super) type Predictors = [Vector; 2];

impl VectorReader {
    pub(super) fn new() -> Self {
        Self {
            codes: CodeTable::new(super::tables::VECTOR_CODES),
        }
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
        let limit = 16 << shift;
        Ok((predicted + difference + limit).rem_euclid(2 * limit) - limit)
    }

    fn difference(bits: &mut BitReader<'_>) -> i32 {
        if !bits.flag() {
            0
        } else if bits.flag() {
            -1
        } else {
            1
        }
    }

    pub(super) fn read(
        &self,
        bits: &mut BitReader<'_>,
        shape: Shape,
        picture: &Picture,
        direction: usize,
        predictors: &mut Predictors,
    ) -> Result<Motion, &'static str> {
        let ranges = picture.ranges[direction];
        let is_frame = picture.lines == Lines::Frame;
        let has_two = matches!(shape, Shape::Fields | Shape::Halves);
        let has_selection = has_two || !is_frame && shape == Shape::Whole;
        // vectors of fields count lines of a field, their predictions those of a frame
        let is_halved = is_frame && shape != Shape::Whole;
        let mut motion = Motion::whole([0; 2], false);
        motion.shape = shape;
        for index in 0..=usize::from(has_two) {
            if has_selection {
                motion.from_bottom[index] = bits.flag();
            }
            let [x, y] = predictors[index];
            let x = self.component(bits, x, ranges[0])?;
            if shape == Shape::Dual {
                motion.difference[0] = Self::difference(bits);
            }
            let y = self.component(bits, if is_halved { y >> 1 } else { y }, ranges[1])?;
            if shape == Shape::Dual {
                motion.difference[1] = Self::difference(bits);
            }
            motion.vectors[index] = [x, y];
            predictors[index] = [x, if is_halved { 2 * y } else { y }];
        }
        if !has_two {
            predictors[1] = predictors[0];
            motion.vectors[1] = motion.vectors[0];
            motion.from_bottom[1] = motion.from_bottom[0];
        }
        Ok(motion)
    }
}

/// Everything a macroblock can be predicted from in one direction.
pub(super) struct Reference<'p> {
    pub(super) planes: &'p Planes,
    /// The first field of the same frame, where that is nearer than the one in `planes`.
    pub(super) first_field: Option<&'p Planes>,
}

/// Where the samples of a macroblock in one plane go, from the first one on.
pub(super) struct Output<'p> {
    pub(super) samples: &'p mut [u8],
    /// Samples between two lines of the picture that is decoded.
    pub(super) stride: usize,
}

pub(super) struct Predictor<'p> {
    pub(super) sequence: &'p Sequence,
    pub(super) picture: &'p Picture,
    pub(super) outputs: [Output<'p>; 3],
}

/// Lines of the macroblock that are predicted with one vector.
#[derive(Clone, Copy)]
struct Part {
    /// Position in the lines of the reference.
    position: (usize, usize),
    height: usize,
    /// First line in the macroblock and distance to the next one.
    first: usize,
    step: usize,
}

impl Predictor<'_> {
    fn part(&mut self, planes: &Planes, lines: Lines, vector: Vector, part: Part, averages: bool) {
        let (chroma_width, chroma_height) = self.sequence.chroma_size();
        let chroma_vector = match self.sequence.chroma {
            Chroma::Yuv444 => vector,
            Chroma::Yuv422 => [vector[0] / 2, vector[1]],
            _ => vector.map(|part| part / 2),
        };
        let sizes = [
            (MACROBLOCK, MACROBLOCK),
            (chroma_width, chroma_height),
            (chroma_width, chroma_height),
        ];
        for (index, output) in self.outputs.iter_mut().enumerate() {
            let (width, full_height) = sizes[index];
            // all numbers of lines are multiples of eight or not scaled at all
            let scaled = |lines: usize| lines * full_height / MACROBLOCK;
            let height = scaled(part.height);
            let vector = if index == 0 { vector } else { chroma_vector };
            let x = (part.position.0 * width / MACROBLOCK) as i32 + (vector[0] >> 1);
            let y = scaled(part.position.1) as i32 + (vector[1] >> 1);
            let first = if part.step == 1 { scaled(part.first) } else { part.first };
            let mut target = Target {
                samples: &mut output.samples[first * output.stride..],
                stride: part.step * output.stride,
                averages,
            };
            let block = HalfSamples {
                position: (x, y),
                fractions: (vector[0] & 1 != 0, vector[1] & 1 != 0),
                size: (width, height),
                round_down: false,
            };
            predict_half(&planes[index], lines, &block, &mut target);
        }
    }

    /// Predicts the macroblock at (`x`, `y`) of the picture in one direction, as the mean with what is already there if
    /// it is the second one.
    pub(super) fn predict(
        &mut self,
        reference: &Reference<'_>,
        motion: &Motion,
        direction: usize,
        (x, y): (usize, usize),
        averages: bool,
    ) {
        let vectors = if self.picture.in_whole_samples[direction] {
            motion.vectors.map(|vector| vector.map(|part| 2 * part))
        } else {
            motion.vectors
        };
        let is_bottom = self.picture.lines == Lines::Bottom;
        // the nearest field with these lines
        let field = |from_bottom: bool| {
            let first = reference.first_field.filter(|_| from_bottom != is_bottom);
            (first.unwrap_or(reference.planes), Lines::of_field(from_bottom))
        };
        let whole = Part {
            position: (x, y),
            height: MACROBLOCK,
            first: 0,
            step: 1,
        };
        let of_field = |field: usize| Part {
            position: (x, y / 2),
            height: MACROBLOCK / 2,
            first: field,
            step: 2,
        };
        match (self.picture.lines, motion.shape) {
            (Lines::Frame, Shape::Whole | Shape::Halves) => {
                self.part(reference.planes, Lines::Frame, vectors[0], whole, averages);
            }
            (Lines::Frame, Shape::Fields) => {
                for (index, vector) in vectors.into_iter().enumerate() {
                    let lines = Lines::of_field(motion.from_bottom[index]);
                    self.part(reference.planes, lines, vector, of_field(index), averages);
                }
            }
            (Lines::Frame, Shape::Dual) => {
                for (index, is_bottom) in [false, true].into_iter().enumerate() {
                    let same = Lines::of_field(is_bottom);
                    self.part(reference.planes, same, vectors[0], of_field(index), averages);
                    let distance = if is_bottom == self.picture.top_field_first {
                        3
                    } else {
                        1
                    };
                    let other = other_field(vectors[0], motion.difference, distance, is_bottom);
                    let lines = Lines::of_field(!is_bottom);
                    self.part(reference.planes, lines, other, of_field(index), true);
                }
            }
            (_, Shape::Whole | Shape::Fields) => {
                let (planes, lines) = field(motion.from_bottom[0]);
                self.part(planes, lines, vectors[0], whole, averages);
            }
            (_, Shape::Halves) => {
                for (index, vector) in vectors.into_iter().enumerate() {
                    let (planes, lines) = field(motion.from_bottom[index]);
                    let first = index * MACROBLOCK / 2;
                    let half = Part {
                        position: (x, y + first),
                        height: MACROBLOCK / 2,
                        first,
                        step: 1,
                    };
                    self.part(planes, lines, vector, half, averages);
                }
            }
            (_, Shape::Dual) => {
                let (planes, lines) = field(is_bottom);
                self.part(planes, lines, vectors[0], whole, averages);
                let (planes, lines) = field(!is_bottom);
                let other = other_field(vectors[0], motion.difference, 1, is_bottom);
                self.part(planes, lines, other, whole, true);
            }
        }
    }
}

/// Vector of dual prime to the field of other parity, which is `distance` fields away.
fn other_field(vector: Vector, difference: Vector, distance: i32, is_bottom: bool) -> Vector {
    let [x, y] = vector.map(|part| (part * distance + i32::from(part > 0)) >> 1);
    let shift = if is_bottom { 1 } else { -1 };
    [x + difference[0], y + difference[1] + shift]
}

/// Shape for the two bits that name it, `None` for a reserved code.
pub(super) const fn shape_of(code: u32, picture: &Picture) -> Option<Shape> {
    let is_frame = matches!(picture.lines, Lines::Frame);
    match (code, is_frame) {
        (1, true) => Some(Shape::Fields),
        (2, true) | (1, false) => Some(Shape::Whole),
        (2, false) => Some(Shape::Halves),
        (3, _) if matches!(picture.kind, Kind::Predicted) => Some(Shape::Dual),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vectors_of_the_other_field_are_scaled() {
        assert_eq!(other_field([3, -3], [0, 0], 1, true), [2, -1]);
        assert_eq!(other_field([3, -3], [1, -1], 3, false), [6, -7]);
    }

    #[test]
    fn vectors_wrap_around() {
        let reader = VectorReader::new();
        // code 010 is a difference of 1
        let mut bits = BitReader::new(&[0b0100_0000]);
        assert_eq!(reader.component(&mut bits, 15, 1), Ok(-16));
    }
}
