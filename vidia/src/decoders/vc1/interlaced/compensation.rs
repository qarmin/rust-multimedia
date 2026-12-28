//! Motion compensation of parts of macroblocks in interlaced frames: section 10.7.4.1 of the standard.

use super::super::{
    compensation::{Filter, Request, Target, View, chroma_vector, predict as compensate},
    macroblock::{BACKWARD, FORWARD, Prediction, SliceDecoder},
    motion::Vector,
    workspace::Shape,
};

/// Part of a macroblock with a vector of its own.
#[derive(Clone, Copy)]
struct Area {
    /// In luma samples and lines of the frame.
    offset: (usize, usize),
    size: (usize, usize),
    has_fields: bool,
}

/// Chroma vectors into fields keep whole lines of the field where luma has them.
fn chroma_in_field(vector: Vector) -> Vector {
    const ROUNDED: [i32; 16] = [0, 0, 1, 2, 4, 4, 5, 6, 2, 2, 3, 8, 6, 6, 7, 12];
    let y = (vector.y >> 4) * 8 + ROUNDED[(vector.y & 15) as usize];
    Vector::new(chroma_vector(vector, false).x, y)
}

/// The field with the line of this position and the position in it.
fn locate_field<'p>(view: &View<'p>, position: Vector) -> (View<'p>, Vector) {
    let line = position.y >> 2;
    let field = View {
        first: (line & 1) as usize,
        step: 2,
        ..*view
    };
    (field, Vector::new(position.x, (line >> 1) * 4 + (position.y & 3)))
}

impl SliceDecoder<'_> {
    /// Predicts both fields of a macroblock. `used` tells for each one which directions count.
    pub(super) fn compensate_fields(&mut self, used: [[bool; 2]; 2]) {
        if !self.has_samples() {
            return;
        }
        let motion = [FORWARD, BACKWARD].map(|direction| self.work.motion[direction].of_macroblock(self.place));
        let mut prediction = Prediction {
            luma: [0; 256],
            chroma: [[0; 64]; 2],
        };
        for (field, used) in used.into_iter().enumerate() {
            let area = Area {
                offset: (0, field),
                size: (16, 8),
                has_fields: true,
            };
            let mut averages = false;
            for direction in [FORWARD, BACKWARD].into_iter().filter(|&direction| used[direction]) {
                self.compensate_area(
                    area,
                    direction,
                    motion[direction][2 * field].vector,
                    averages,
                    &mut prediction,
                );
                averages = true;
            }
        }
        self.put(&prediction);
    }

    /// Predicts a macroblock with four vectors into the past.
    pub(super) fn compensate_quarters(&mut self) {
        if !self.has_samples() {
            return;
        }
        let motion = self.work.motion[FORWARD].of_macroblock(self.place);
        let has_fields = self.work.macroblocks[self.index()].shape == Shape::FourInFields;
        let mut prediction = Prediction {
            luma: [0; 256],
            chroma: [[0; 64]; 2],
        };
        for (block, motion) in motion.into_iter().enumerate() {
            let line = if has_fields { block / 2 } else { block / 2 * 8 };
            let area = Area {
                offset: (block % 2 * 8, line),
                size: (8, 8),
                has_fields,
            };
            self.compensate_area(area, FORWARD, motion.vector, false, &mut prediction);
        }
        self.put(&prediction);
    }

    fn compensate_area(&self, area: Area, direction: usize, vector: Vector, averages: bool, out: &mut Prediction) {
        let Some(view) = self.references.views[direction] else {
            return;
        };
        let chroma = if area.has_fields {
            chroma_in_field(vector)
        } else {
            chroma_vector(vector, false)
        };
        let Prediction { luma, chroma: [u, v] } = out;
        let step = if area.has_fields { 2 } else { 1 };
        for (plane, samples) in [&mut luma[..], &mut u[..], &mut v[..]].into_iter().enumerate() {
            let shift = usize::from(plane > 0);
            let width = 16 >> shift;
            let (x, line) = area.offset;
            // the lines of the bottom field begin with the second one in chroma, too
            let (x, line) = (x >> shift, if area.has_fields { line } else { line >> shift });
            let origin = Vector::new(
                ((self.place.0 * width + x) * 4) as i32,
                ((self.place.1 * width + line) * 4) as i32,
            );
            let position = origin.zip(if plane == 0 { vector } else { chroma }, |a, b| a + b);
            let (view, position) = if area.has_fields {
                locate_field(&view, position)
            } else {
                (view, position)
            };
            let request = Request {
                plane,
                position,
                size: (area.size.0 >> shift, area.size.1 >> shift),
                filter: if plane == 0 { Filter::Bicubic } else { Filter::Bilinear },
                rounds_down: self.rounds_down,
            };
            let mut target = Target {
                samples: &mut samples[line * width + x..],
                stride: width * step,
                averages,
            };
            compensate(&view, request, &mut target);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chroma_vectors_into_fields() {
        let y = |y| chroma_in_field(Vector::new(0, y)).y;
        assert_eq!([4, 8, 11, 16, -4].map(y), [4, 2, 8, 8, -2]);
    }
}
