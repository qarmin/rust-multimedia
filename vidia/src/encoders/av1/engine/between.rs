//! Samples half way between those of a picture. The average of two of them is nearly the prediction at a quarter of a sample, which is enough to
//! compare vectors and takes no filter for each of them.

use super::{
    motion::{Area, Halfway, SIDE, Vector, halfway, position},
    picture::{BORDER, ReferencePlane},
    pixel::Pixel,
};
use crate::encoders::common::kernels::Block;

const WHOLE: usize = 0;
const HALF_X: usize = 1;
const HALF_Y: usize = 2;
const CENTRE: usize = 3;
const PLANES: usize = 3;

/// A plane, and whether the sample is one further to the right or below.
type Place = (usize, i32, i32);

/// The two samples that are nearest to a quarter position, by the fraction of y, then of x.
const NEAREST: [[[Place; 2]; 4]; 4] = [
    [
        [(WHOLE, 0, 0), (WHOLE, 0, 0)],
        [(WHOLE, 0, 0), (HALF_X, 0, 0)],
        [(HALF_X, 0, 0), (HALF_X, 0, 0)],
        [(HALF_X, 0, 0), (WHOLE, 1, 0)],
    ],
    [
        [(WHOLE, 0, 0), (HALF_Y, 0, 0)],
        [(HALF_X, 0, 0), (HALF_Y, 0, 0)],
        [(HALF_X, 0, 0), (CENTRE, 0, 0)],
        [(HALF_X, 0, 0), (HALF_Y, 1, 0)],
    ],
    [
        [(HALF_Y, 0, 0), (HALF_Y, 0, 0)],
        [(HALF_Y, 0, 0), (CENTRE, 0, 0)],
        [(CENTRE, 0, 0), (CENTRE, 0, 0)],
        [(CENTRE, 0, 0), (HALF_Y, 1, 0)],
    ],
    [
        [(HALF_Y, 0, 0), (WHOLE, 0, 1)],
        [(HALF_Y, 0, 0), (HALF_X, 0, 1)],
        [(CENTRE, 0, 0), (HALF_X, 0, 1)],
        [(HALF_Y, 1, 0), (HALF_X, 0, 1)],
    ],
];

/// Samples of a block in rows of `SIDE`.
pub type NearSamples<S> = [S; SIDE * SIDE];

pub struct Between<S>([Vec<S>; PLANES]);

impl<S: Pixel> Between<S> {
    pub fn new(plane: &ReferencePlane<S>) -> Self {
        Self([Halfway::Right, Halfway::Below, Halfway::Both].map(|way| halfway(plane, BORDER, way)))
    }

    /// Two blocks whose average is nearly the prediction by a vector in quarters of a sample, one if they are the same.
    fn nearest<'a>(
        &'a self,
        plane: &'a ReferencePlane<S>,
        area: Area,
        vector: Vector,
    ) -> (Block<'a, S>, Option<Block<'a, S>>) {
        let (x, across) = position(area.x, vector.x, false, area.width, plane.width);
        let (y, down) = position(area.y, vector.y, false, area.height, plane.height);
        let places = NEAREST[down as usize >> 2][across as usize >> 2];
        let [first, second] = places.map(|(from, right, below)| {
            let samples = match from {
                WHOLE => plane.from(x + right, y + below),
                half => &self.0[half - 1][plane.place(x + right, y + below)..],
            };
            (samples, plane.stride)
        });
        (first, (places[0] != places[1]).then_some(second))
    }

    /// How much a block differs from nearly the prediction by a vector.
    pub fn difference(&self, plane: &ReferencePlane<S>, source: Block<S>, area: Area, vector: Vector) -> u32 {
        match self.nearest(plane, area, vector) {
            (one, None) => S::satd(source, one, area.size()),
            (first, Some(second)) => S::satd_of_average(source, first, second, area.size()),
        }
    }

    /// Nearly the prediction by a vector. Its averages are rounded down, as they are averaged once more with rounding up.
    pub fn predict(&self, plane: &ReferencePlane<S>, area: Area, vector: Vector, out: &mut NearSamples<S>) {
        let rows = out.as_chunks_mut::<SIDE>().0.iter_mut().take(area.height);
        match self.nearest(plane, area, vector) {
            (one, None) => {
                for (to, from) in rows.zip(one.0.chunks(one.1)) {
                    to[..area.width].copy_from_slice(&from[..area.width]);
                }
            }
            (first, Some(second)) => {
                let from = first.0.chunks(first.1).zip(second.0.chunks(second.1));
                for (to, (first, second)) in rows.zip(from) {
                    let from = first[..area.width].iter().zip(&second[..area.width]);
                    for (to, (&first, &second)) in to.iter_mut().zip(from) {
                        *to = first.midpoint_down(second);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::av1::engine::{
        motion::{Motion, Prediction, predict},
        picture::{Plane, Reference},
    };

    #[test]
    fn averages_are_nearly_the_prediction_everywhere() {
        const SIZE: usize = 48;
        const MOST: f64 = 2.5;
        let mut plane = Plane::new(SIZE, SIZE);
        for (index, sample) in plane.data.iter_mut().enumerate() {
            let (x, y) = ((index % SIZE) as f64, (index / SIZE) as f64);
            *sample = (128.0 + 60.0 * (x * 0.3).sin() + 50.0 * (y * 0.25 + x * 0.1).cos()) as u8;
        }
        let planes = [
            plane.clone(),
            Plane::new(SIZE / 2, SIZE / 2),
            Plane::new(SIZE / 2, SIZE / 2),
        ];
        let reference = Reference::new(&planes, SIZE, SIZE, true);
        let between = reference.between.as_ref().expect("it was asked for");
        let area = Area {
            x: 16,
            y: 8,
            width: 32,
            height: 32,
        };
        let mut exact = Prediction::default();
        let mut near = [0; SIDE * SIDE];
        // also far outside of the picture on both sides
        for (y, x) in (-3..=3).flat_map(|y| (-3..=3).map(move |x| (y * 130, x * 134))) {
            let vector = Vector { y, x };
            let motion = Motion {
                reference: &reference,
                vector,
            };
            predict(0, area, 0, &[motion], &mut exact);
            between.predict(&reference.planes[0], area, vector, &mut near);
            let rows = exact.samples.chunks(SIDE).zip(near.chunks(SIDE)).take(area.height);
            let error: f64 = rows
                .flat_map(|(a, b)| a[..area.width].iter().zip(&b[..area.width]))
                .map(|(&a, &b)| f64::from(a.abs_diff(b)))
                .sum();
            assert!(error / 1024.0 < MOST, "{vector:?}: {error}");
        }
    }
}
