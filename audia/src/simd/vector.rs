//! Several numbers at once.

use core::ops::{Add, Mul, Neg, Sub};

use crate::lanes::{LANES, Lanes};

/// A kind of processor. Its value is the proof that the processor at hand is one.
///
/// Slices have to be long enough, otherwise the functions panic.
pub(crate) trait Vectors: Copy {
    type Vector: Copy
        + Add<Output = Self::Vector>
        + Sub<Output = Self::Vector>
        + Mul<Output = Self::Vector>
        + Neg<Output = Self::Vector>;
    /// Numbers in a vector.
    const COUNT: usize;

    fn splat(self, value: f32) -> Self::Vector;
    fn load_at(self, from: &[f32], at: usize) -> Self::Vector;
    fn store_at(self, vector: Self::Vector, to: &mut [f32], at: usize);

    #[inline(always)]
    fn load(self, from: &[f32]) -> Self::Vector {
        self.load_at(from, 0)
    }

    #[inline(always)]
    fn store(self, vector: Self::Vector, to: &mut [f32]) {
        self.store_at(vector, to, 0);
    }

    fn reversed(self, vector: Self::Vector) -> Self::Vector;
    /// The first and the second numbers of pairs.
    fn load_pairs(self, from: &[[f32; 2]]) -> [Self::Vector; 2];
    fn store_pairs(self, pairs: [Self::Vector; 2], to: &mut [[f32; 2]]);
    /// Writes the first numbers of all vectors, then the second ones and so on.
    fn store_columns(self, columns: [Self::Vector; 8], to: &mut [[f32; 8]]);
}

/// Vectors in plain Rust, for every processor.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Plain;

#[expect(clippy::indexing_slicing, reason = "the caller gives enough numbers")]
impl Vectors for Plain {
    type Vector = Lanes;
    const COUNT: usize = LANES;

    #[inline(always)]
    fn splat(self, value: f32) -> Lanes {
        Lanes([value; LANES])
    }

    #[inline(always)]
    fn load_at(self, from: &[f32], at: usize) -> Lanes {
        let from = &from[at..][..LANES];
        Lanes([from[0], from[1], from[2], from[3]])
    }

    #[inline(always)]
    fn store_at(self, vector: Lanes, to: &mut [f32], at: usize) {
        to[at..][..LANES].copy_from_slice(&vector.0);
    }

    #[inline(always)]
    fn reversed(self, Lanes([a, b, c, d]): Lanes) -> Lanes {
        Lanes([d, c, b, a])
    }

    #[inline(always)]
    fn load_pairs(self, from: &[[f32; 2]]) -> [Lanes; 2] {
        let [a, b, c, d] = [from[0], from[1], from[2], from[3]];
        [Lanes([a[0], b[0], c[0], d[0]]), Lanes([a[1], b[1], c[1], d[1]])]
    }

    #[inline(always)]
    fn store_pairs(self, [first, second]: [Lanes; 2], to: &mut [[f32; 2]]) {
        for (lane, to) in to[..LANES].iter_mut().enumerate() {
            *to = [first.0[lane], second.0[lane]];
        }
    }

    #[inline(always)]
    fn store_columns(self, columns: [Lanes; 8], to: &mut [[f32; 8]]) {
        for (lane, to) in to[..LANES].iter_mut().enumerate() {
            for (to, column) in to.iter_mut().zip(&columns) {
                *to = column.0[lane];
            }
        }
    }
}

/// One number, for transforms that are too short for more.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Single;

#[expect(clippy::indexing_slicing, reason = "the caller gives enough numbers")]
impl Vectors for Single {
    type Vector = f32;
    const COUNT: usize = 1;

    #[inline(always)]
    fn splat(self, value: f32) -> f32 {
        value
    }

    #[inline(always)]
    fn load_at(self, from: &[f32], at: usize) -> f32 {
        from[at]
    }

    #[inline(always)]
    fn store_at(self, vector: f32, to: &mut [f32], at: usize) {
        to[at] = vector;
    }

    #[inline(always)]
    fn reversed(self, vector: f32) -> f32 {
        vector
    }

    #[inline(always)]
    fn load_pairs(self, from: &[[f32; 2]]) -> [f32; 2] {
        from[0]
    }

    #[inline(always)]
    fn store_pairs(self, pairs: [f32; 2], to: &mut [[f32; 2]]) {
        to[0] = pairs;
    }

    #[inline(always)]
    fn store_columns(self, columns: [f32; 8], to: &mut [[f32; 8]]) {
        to[0] = columns;
    }
}
