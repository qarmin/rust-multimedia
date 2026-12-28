//! Transforms whose size is fifteen times a power of two, made of small ones whose sizes have no common factor and therefore need no turns in between (Good and Thomas).
#![expect(
    clippy::indexing_slicing,
    reason = "all slices have lengths that follow from the size of the transform"
)]

use alloc::{vec, vec::Vec};

use super::{Complex, Fft, add, load, sub};
use crate::simd::{Plain, Vectors};

const ROWS: usize = 15;
/// Parts of the turns by a third, one fifth and two fifths of a circle.
const THIRD_SIN: f32 = -0.866_025_4;
const FIFTH: Complex = [0.309_017, -0.951_056_5];
const TWO_FIFTHS: Complex = [-0.809_017, -0.587_785_25];

#[derive(Debug, Clone)]
pub(crate) struct FifteenFft {
    columns: usize,
    fft: Fft,
    /// For every place in the rows, where its number comes from and where it goes.
    from: Vec<u16>,
    to: Vec<u16>,
    re: Vec<f32>,
    im: Vec<f32>,
}

impl FifteenFft {
    /// The size is fifteen times a power of two from 4 on.
    pub(crate) fn new(size: usize) -> Self {
        let columns = size / ROWS;
        debug_assert!(size.is_multiple_of(ROWS));
        let places = (0..ROWS).flat_map(|row| (0..columns).map(move |column| (row, column)));
        let from = places.map(|(row, column)| ((row * columns + column * ROWS) % size) as u16);
        let mut to = vec![0; size];
        for number in 0..size {
            to[number % ROWS * columns + number % columns] = number as u16;
        }
        Self {
            columns,
            fft: Fft::new(columns),
            from: from.collect(),
            to,
            re: vec![0.0; size],
            im: vec![0.0; size],
        }
    }

    /// The same as [`Fft::run_with`].
    #[inline(always)]
    pub(crate) fn run_with<V: Vectors>(&mut self, vectors: V, re: &mut [f32], im: &mut [f32]) {
        for (inside, outside) in [(&mut self.re, &*re), (&mut self.im, &*im)] {
            for (to, &from) in inside.iter_mut().zip(&self.from) {
                *to = outside[usize::from(from)];
            }
        }
        let rows = self.re.chunks_exact_mut(self.columns);
        for (re, im) in rows.zip(self.im.chunks_exact_mut(self.columns)) {
            self.fft.run_with(vectors, re, im);
        }
        if self.columns >= V::COUNT {
            all_columns(vectors, self.columns, &mut self.re, &mut self.im);
        } else {
            all_columns(Plain, self.columns, &mut self.re, &mut self.im);
        }
        for (inside, outside) in [(&self.re, re), (&self.im, im)] {
            for (from, &to) in inside.iter().zip(&self.to) {
                outside[usize::from(to)] = *from;
            }
        }
    }
}

#[inline(always)]
fn all_columns<V: Vectors>(vectors: V, columns: usize, re: &mut [f32], im: &mut [f32]) {
    for at in (0..columns).step_by(V::COUNT) {
        let mut x = [[vectors.splat(0.0); 2]; ROWS];
        for (row, x) in x.iter_mut().enumerate() {
            *x = load(vectors, (re, im), row * columns + at);
        }
        let x = fifteen(vectors, x);
        for (row, [real, imaginary]) in x.into_iter().enumerate() {
            vectors.store(real, &mut re[row * columns + at..]);
            vectors.store(imaginary, &mut im[row * columns + at..]);
        }
    }
}

/// The transform of fifteen numbers in each lane, from five of three and three of five.
#[inline(always)]
fn fifteen<V: Vectors>(vectors: V, x: [Complex<V::Vector>; ROWS]) -> [Complex<V::Vector>; ROWS] {
    let mut threes = [[[vectors.splat(0.0); 2]; 5]; 3];
    for column in 0..5 {
        let part = three(
            vectors,
            [x[3 * column], x[(5 + 3 * column) % ROWS], x[(10 + 3 * column) % ROWS]],
        );
        for (row, value) in part.into_iter().enumerate() {
            threes[row][column] = value;
        }
    }
    let mut out = x;
    for (row, part) in threes.into_iter().enumerate() {
        let part = five(vectors, part);
        for (number, value) in part.into_iter().enumerate() {
            // The only number below 15 that leaves both of these rests.
            out[(10 * row + 6 * number) % ROWS] = value;
        }
    }
    out
}

#[inline(always)]
fn three<V: Vectors>(vectors: V, [a, b, c]: [Complex<V::Vector>; 3]) -> [Complex<V::Vector>; 3] {
    let half = vectors.splat(-0.5);
    let sin = vectors.splat(THIRD_SIN);
    let (sum, difference) = (add(b, c), sub(b, c));
    let middle = [a[0] + sum[0] * half, a[1] + sum[1] * half];
    // turned by a right angle
    let side = [-(difference[1] * sin), difference[0] * sin];
    [add(a, sum), add(middle, side), sub(middle, side)]
}

#[inline(always)]
fn five<V: Vectors>(vectors: V, [zero, one, two, three, four]: [Complex<V::Vector>; 5]) -> [Complex<V::Vector>; 5] {
    let [cos_1, sin_1] = FIFTH.map(|value| vectors.splat(value));
    let [cos_2, sin_2] = TWO_FIFTHS.map(|value| vectors.splat(value));
    let (outer, outer_difference) = (add(one, four), sub(one, four));
    let (inner, inner_difference) = (add(two, three), sub(two, three));
    let mix = |x: Complex<V::Vector>, y: Complex<V::Vector>, first, second| {
        [x[0] * first + y[0] * second, x[1] * first + y[1] * second]
    };
    let first = add(zero, mix(outer, inner, cos_1, cos_2));
    let second = add(zero, mix(outer, inner, cos_2, cos_1));
    let first_side = mix(outer_difference, inner_difference, sin_1, sin_2);
    let second_side = mix(outer_difference, inner_difference, sin_2, -sin_1);
    let first_side = [-first_side[1], first_side[0]];
    let second_side = [-second_side[1], second_side[0]];
    [
        add(zero, add(outer, inner)),
        add(first, first_side),
        add(second, second_side),
        sub(second, second_side),
        sub(first, first_side),
    ]
}
