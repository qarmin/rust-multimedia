//! Macroblocks of interlaced frames: sections 10.7 and 10.8 of the standard.

use super::{
    super::{
        frame::Kind,
        header::{Parsed, malformed},
        macroblock::{BACKWARD, FORWARD, Residual, SliceDecoder},
        motion::{Motion, Vector, median_of_vectors},
        workspace::{LUMA_BLOCKS, Macroblock, Shape},
    },
    vectors::Differences,
};

/// Type of an inter macroblock and what is sent for it.
#[derive(Clone, Copy)]
struct Mode {
    shape: Shape,
    /// Only for one vector, the other types have a pattern of their own.
    has_difference: bool,
    has_pattern: bool,
    has_field_transform: bool,
}

impl Mode {
    const SKIPPED: Self = Self {
        shape: Shape::One,
        has_difference: false,
        has_pattern: false,
        has_field_transform: false,
    };

    /// `None` for intra.
    fn from_index(index: u8, allows_four_vectors: bool) -> Option<Self> {
        const FIRST_WITHOUT_DIFFERENCE: u8 = 3;
        const FIRST_WITH_FIELDS: u8 = 5;
        const LAST_IN_ALL: u8 = 7;
        const SHAPES: [Shape; 3] = [Shape::TwoFields, Shape::Four, Shape::FourInFields];
        let last = if allows_four_vectors {
            LAST_IN_ALL + 6
        } else {
            LAST_IN_ALL
        };
        if index > last {
            return None;
        }
        // each type comes with a transform of the frame, of the fields and without any
        let (shape, transform) = if index < FIRST_WITH_FIELDS {
            (Shape::One, index % FIRST_WITHOUT_DIFFERENCE)
        } else {
            let index = index - FIRST_WITH_FIELDS;
            (SHAPES[usize::from(index / 3)], index % 3)
        };
        Some(Self {
            shape,
            has_difference: index < FIRST_WITHOUT_DIFFERENCE,
            has_pattern: transform < 2,
            has_field_transform: transform == 1 || transform == 2 && shape.has_fields(),
        })
    }
}

/// For which half of a macroblock a neighbor is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Half {
    /// Lines of the frame, whose vectors into fields count with their mean.
    Frame,
    Top,
    Bottom,
}

fn median_or_only(candidates: &[Vector]) -> Vector {
    match *candidates {
        [] => Vector::ZERO,
        [only] => only,
        [a, b] => median_of_vectors([a, b, Vector::ZERO]),
        [a, b, c, ..] => median_of_vectors([a, b, c]),
    }
}

/// Prefers vectors into the field that most of the candidates point to.
fn from_majority(candidates: &[Vector]) -> Vector {
    const INTO_OPPOSITE: i32 = 4;
    let is_opposite = |vector: &Vector| vector.y & INTO_OPPOSITE != 0;
    let opposite = candidates.iter().filter(|vector| is_opposite(vector)).count();
    if candidates.len() < 3 && candidates.len() != 2 || candidates.len() == 3 && opposite % 3 == 0 {
        return median_or_only(candidates);
    }
    let prefers_opposite = opposite * 2 > candidates.len();
    candidates
        .iter()
        .copied()
        .find(|vector| is_opposite(vector) == prefers_opposite)
        .unwrap_or_default()
}

impl SliceDecoder<'_> {
    pub(crate) fn interlaced_frame(&mut self) -> Parsed<()> {
        let index = self.index();
        let is_skipped = self.picture.skipped.mark(&mut self.bits, index);
        let mode = if is_skipped {
            Mode::SKIPPED
        } else {
            let allows_four = self.picture.allows_four_vectors;
            let tables = &self.tables.interlaced;
            let table = if allows_four {
                &tables.four_vector_frame_modes
            } else {
                &tables.frame_modes
            };
            let Some(mode) = table[self.picture.mode_table].read(&mut self.bits) else {
                return malformed("mode of a VC-1 macroblock");
            };
            let Some(mode) = Mode::from_index(mode, allows_four) else {
                return self.intra_in_frame();
            };
            mode
        };
        self.work.macroblocks[index] = Macroblock {
            shape: mode.shape,
            has_field_transform: mode.has_field_transform,
            ..Macroblock::default()
        };
        let pattern = if self.picture.kind == Kind::Bidirectional {
            self.bidirectional_in_frame(mode, is_skipped)?
        } else {
            self.predicted_in_frame(mode)?
        };
        if mode.has_pattern {
            self.residual(pattern)
        } else {
            self.no_blocks();
            Ok(())
        }
    }

    fn intra_in_frame(&mut self) -> Parsed<()> {
        let has_field_transform = self.bits.flag();
        let pattern = if self.bits.flag() {
            self.interlaced_pattern()?
        } else {
            0
        };
        let predicts_ac = self.bits.flag();
        let quantizer = self.quantizer()?;
        self.begin_intra(has_field_transform);
        self.blocks(Residual {
            pattern,
            quantizer,
            predicts_ac,
            transform: None,
        })
    }

    fn pattern_if(&mut self, is_there: bool) -> Parsed<u8> {
        if is_there { self.interlaced_pattern() } else { Ok(0) }
    }

    /// Which vectors differ from their prediction, the first one in the highest bit.
    fn sent_vectors(&mut self, count: usize) -> Parsed<u8> {
        let tables = &self.tables.interlaced;
        let table = if count == LUMA_BLOCKS {
            &tables.four_vectors[self.picture.four_vector_table]
        } else {
            &tables.two_vectors[self.picture.two_vector_table]
        };
        match table.read(&mut self.bits) {
            Some(sent) => Ok(sent),
            None => malformed("VC-1 pattern of motion vectors"),
        }
    }

    fn predicted_in_frame(&mut self, mode: Mode) -> Parsed<u8> {
        let pattern = self.pattern_if(mode.has_pattern)?;
        match mode.shape {
            Shape::One => {
                let vector = self.vector_in_frame(FORWARD, 0, Half::Frame, mode.has_difference)?;
                self.work.motion[FORWARD].fill(self.place, Motion::new(vector));
                self.compensate_one([Some(vector), None]);
            }
            Shape::TwoFields => {
                let sent = self.sent_vectors(2)?;
                for (field, half) in [Half::Top, Half::Bottom].into_iter().enumerate() {
                    let vector = self.vector_in_frame(FORWARD, 2 * field, half, sent >> (1 - field) & 1 != 0)?;
                    self.set_row(FORWARD, field, vector);
                }
                self.compensate_fields([FORWARD; 2].map(|direction| [direction == FORWARD, false]));
            }
            Shape::Four | Shape::FourInFields => {
                let sent = self.sent_vectors(LUMA_BLOCKS)?;
                for block in 0..LUMA_BLOCKS {
                    let half = match (mode.shape, block / 2) {
                        (Shape::Four, _) => Half::Frame,
                        (_, 0) => Half::Top,
                        _ => Half::Bottom,
                    };
                    let is_sent = sent >> (LUMA_BLOCKS - 1 - block) & 1 != 0;
                    let vector = self.vector_in_frame(FORWARD, block, half, is_sent)?;
                    self.work.motion[FORWARD].set(self.place, block, Motion::new(vector));
                }
                self.compensate_quarters();
            }
        }
        Ok(pattern)
    }

    /// Stores the vector of one field of the macroblock.
    fn set_row(&mut self, direction: usize, field: usize, vector: Vector) {
        for block in [2 * field, 2 * field + 1] {
            self.work.motion[direction].set(self.place, block, Motion::new(vector));
        }
    }

    fn bidirectional_in_frame(&mut self, mode: Mode, is_skipped: bool) -> Parsed<u8> {
        let index = self.index();
        let has_fields = mode.shape.has_fields();
        let is_direct = self.picture.direct.mark(&mut self.bits, index);
        let used = if is_direct {
            [[true; 2]; 2]
        } else {
            let directions = self.read_directions();
            let switches = has_fields && directions != [true; 2] && self.bits.flag();
            [
                directions,
                if switches {
                    directions.map(|used| !used)
                } else {
                    directions
                },
            ]
        };
        let pattern = if is_skipped {
            0
        } else {
            self.pattern_if(mode.has_pattern)?
        };
        if is_direct {
            for (direction, vectors) in self.direct_in_frame().into_iter().enumerate() {
                for (field, vector) in vectors.into_iter().enumerate() {
                    self.set_row(direction, field, if has_fields { vector } else { vectors[0] });
                }
            }
        } else if has_fields {
            self.read_field_vectors(used)?;
        } else {
            let sent = if used[0] == [true; 2] && !is_skipped {
                let sent = self.sent_vectors(2)?;
                [sent & 0b10 != 0, sent & 0b01 != 0]
            } else {
                [mode.has_difference; 2]
            };
            for direction in [FORWARD, BACKWARD] {
                let vector = if used[0][direction] {
                    self.vector_in_frame(direction, 0, Half::Frame, sent[direction])?
                } else {
                    self.predict_in_frame(direction, 0, Half::Top)
                };
                self.work.motion[direction].fill(self.place, Motion::new(vector));
            }
        }
        if has_fields {
            self.compensate_fields(used);
        } else {
            let vectors = [FORWARD, BACKWARD].map(|direction| self.work.motion[direction].of_macroblock(self.place)[0]);
            self.compensate_one(
                [FORWARD, BACKWARD].map(|direction| used[0][direction].then_some(vectors[direction].vector)),
            );
        }
        Ok(pattern)
    }

    /// Vectors of a bidirectional macroblock with one for each field. `used` tells the directions of both fields.
    fn read_field_vectors(&mut self, used: [[bool; 2]; 2]) -> Parsed<()> {
        const HALVES: [Half; 2] = [Half::Top, Half::Bottom];
        let is_interpolated = used[0] == [true; 2];
        let sent = self.sent_vectors(if is_interpolated { LUMA_BLOCKS } else { 2 })?;
        let mut vectors = [[Vector::ZERO; 2]; 2];
        for (field, half) in HALVES.into_iter().enumerate() {
            for direction in [FORWARD, BACKWARD] {
                vectors[direction][field] = if used[field][direction] {
                    let bit = if is_interpolated {
                        3 - 2 * field - direction
                    } else {
                        1 - field
                    };
                    self.vector_in_frame(direction, 2 * field, half, sent >> bit & 1 != 0)?
                } else {
                    self.predict_in_frame(direction, 2 * field, half)
                };
            }
        }
        if used[0] != used[1] {
            // each direction has only the vector of one field, which stands for both
            for (direction, vectors) in vectors.iter_mut().enumerate() {
                *vectors = [vectors[usize::from(!used[0][direction])]; 2];
            }
        }
        for (direction, vectors) in vectors.into_iter().enumerate() {
            for (field, vector) in vectors.into_iter().enumerate() {
                self.set_row(direction, field, vector);
            }
        }
        Ok(())
    }

    /// Vectors of both fields into the past and the future that follow from the future picture.
    fn direct_in_frame(&self) -> [[Vector; 2]; 2] {
        let (x, y) = self.place;
        let width = 2 * self.work.size.0;
        let motion = self.references.future.map_or(&[][..], |future| &future.motion[0]);
        let is_alike = motion.len() == self.work.motion[FORWARD].blocks.len();
        let vectors = [0, 1].map(|half| {
            let motion = motion.get((2 * y + half) * width + 2 * x).filter(|_| is_alike);
            motion.map_or(Vector::ZERO, |motion| motion.vector)
        });
        let scale = self.header.fraction.scale();
        [scale, scale - 256].map(|scale| vectors.map(|vector| vector.map(|value| (value * scale + 128) >> 8)))
    }

    /// Vector of the block of a neighbor, or the mean of both fields for a frame.
    fn neighbor(&self, direction: usize, (x, y): (usize, usize), block: usize, half: Half) -> Option<Vector> {
        let info = &self.work.macroblocks[y * self.work.size.0 + x];
        if info.is_intra(0) {
            return None;
        }
        let blocks = self.work.motion[direction]
            .of_macroblock((x, y))
            .map(|motion| motion.vector);
        let (row, column) = (block / 2, block % 2);
        Some(match half {
            _ if !info.shape.has_fields() => blocks[2 * row + column],
            Half::Frame => blocks[column].zip(blocks[2 + column], |a, b| (a + b + 1) >> 1),
            Half::Top => blocks[column],
            Half::Bottom => blocks[2 + column],
        })
    }

    /// Prediction of one of four vectors; macroblocks with fewer ask for the block at their upper left.
    fn predict_in_frame(&self, direction: usize, block: usize, half: Half) -> Vector {
        let (x, y) = self.place;
        let columns = self.work.size.0;
        let own = self.work.motion[direction]
            .of_macroblock(self.place)
            .map(|motion| motion.vector);
        let is_right = block % 2 == 1;
        let left = if is_right {
            Some(own[block - 1])
        } else if x > 0 {
            self.neighbor(direction, (x - 1, y), block + 1, half)
        } else {
            None
        };
        let others = if half == Half::Frame && block >= 2 {
            [Some(own[0]), Some(own[1])]
        } else if y > self.first_row {
            // the lower blocks of macroblocks above
            let above = self.neighbor(direction, (x, y - 1), 2 + block % 2, half);
            let side = if x + 1 < columns {
                self.neighbor(direction, (x + 1, y - 1), 2, half)
            } else if x > 0 {
                self.neighbor(direction, (x - 1, y - 1), 3, half)
            } else {
                None
            };
            [above, side]
        } else {
            [None, None]
        };
        let mut candidates = [Vector::ZERO; 3];
        let mut count = 0;
        for vector in [left, others[0], others[1]].into_iter().flatten() {
            candidates[count] = vector;
            count += 1;
        }
        if half == Half::Frame {
            median_or_only(&candidates[..count])
        } else {
            from_majority(&candidates[..count])
        }
    }

    fn vector_in_frame(&mut self, direction: usize, block: usize, half: Half, is_sent: bool) -> Parsed<Vector> {
        let picture = self.picture;
        let difference = if is_sent {
            Differences {
                table: &self.tables.interlaced.one_field_motion[picture.motion_table],
                range: picture.range,
                is_extended: picture.extended_differences,
            }
            .read_plain(&mut self.bits)?
        } else {
            Vector::ZERO
        };
        let predicted = self.predict_in_frame(direction, block, half);
        Ok(predicted.wrapping_add(difference, picture.range.limits()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes() {
        let has_difference = |index| Mode::from_index(index, false).map(|mode| mode.has_difference);
        assert_eq!([2, 3, 8].map(has_difference), [Some(true), Some(false), None]);
        let mode = Mode::from_index(13, true).unwrap();
        assert!(mode.shape == Shape::FourInFields && mode.has_field_transform && !mode.has_pattern);
        assert!(Mode::from_index(14, true).is_none());
    }

    #[test]
    fn vectors_into_the_field_of_the_majority() {
        let vectors = [Vector::new(1, 4), Vector::new(2, 0), Vector::new(3, 8)];
        assert_eq!(from_majority(&vectors), vectors[1]);
        assert_eq!(from_majority(&vectors[..2]), vectors[1]);
        assert_eq!(from_majority(&vectors[..1]), vectors[0]);
        assert_eq!(
            from_majority(&[Vector::new(1, 4), Vector::new(5, 12), Vector::new(2, 0)]),
            Vector::new(1, 4)
        );
    }
}
