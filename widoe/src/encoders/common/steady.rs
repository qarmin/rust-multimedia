//! Takes noise out of the pictures that many others are predicted from, by averaging them with the pictures around them along the motion.
//! Noise costs bits in such a picture, and those that are predicted from it have to code the difference to it once more.

#![allow(
    clippy::inline_always,
    clippy::allow_attributes,
    reason = "only code that is inlined into a function with target features is compiled for them"
)]

use crate::encoders::common::{kernels::Block, share};

mod between;

use between::{Around, BEFORE, Square, TAPS, between};

/// Side of the blocks that a vector is searched for, in samples of luma.
const BLOCK: usize = 16;
/// Side of the parts that the vector is improved for and that count more or less.
const PART: usize = 8;
const PARTS: usize = BLOCK / PART;
/// Places between two samples, in eighths, for which vectors of luma use every other one.
const EIGHTHS: i32 = 8;
const NEIGHBOURS: [(i32, i32); 8] = [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)];
const WHOLE_STEPS: [i32; 4] = [8, 4, 2, 1];
const MAX_ROUNDS: usize = 8;
/// Longest vectors in whole samples.
const REACH: i32 = 128;
/// What a neighbour counts next to the picture itself when it shows just the same.
const WEIGHT: f32 = 0.4;
const LOSS_BY_DISTANCE: f32 = 0.1;
/// Mean squared difference, in squares of the step, for which a neighbour counts less by the factor e.
const USUAL_ERROR: f32 = 0.25;
/// The same from which on it does not count at all.
const HOPELESS: f32 = 1.5;
/// Difference of a sample, in steps, from which on it does not count.
const MOST_DIFFERENCE: f32 = 1.5;

pub trait Sample: Copy + Default + Send + Sync + Into<i32> {
    /// The highest value that samples have, 10 bits for those of two bytes.
    const BRIGHTEST: i32;
    /// The sample with a value from zero to the highest one.
    fn of(value: i32) -> Self;

    /// [`between`] on a processor with AVX2.
    ///
    /// # Safety
    ///
    /// The processor must have AVX2.
    #[inline(always)]
    unsafe fn between_faster<const SIDE: usize>(around: Around<'_, Self>, phases: [usize; 2], out: &mut Square<SIDE>) {
        between(around, phases, out);
    }
}

impl Sample for u8 {
    const BRIGHTEST: i32 = 255;

    fn of(value: i32) -> Self {
        value as Self
    }

    #[cfg(target_arch = "x86_64")]
    #[inline(always)]
    unsafe fn between_faster<const SIDE: usize>(around: Around<'_, Self>, phases: [usize; 2], out: &mut Square<SIDE>) {
        // SAFETY: the caller knows that the processor has AVX2
        unsafe { between::avx2::between(around, phases, out) };
    }
}

impl Sample for u16 {
    const BRIGHTEST: i32 = 1023;

    fn of(value: i32) -> Self {
        value as Self
    }
}

/// A plane with the distance of its rows.
#[derive(Clone, Copy)]
pub struct View<'a, S> {
    pub samples: &'a [S],
    pub stride: usize,
    pub width: usize,
    pub height: usize,
}

/// In eighths of a sample.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Vector {
    y: i32,
    x: i32,
}

/// Another picture that shows nearly the same.
pub struct Neighbour<'a, S> {
    pub planes: [View<'a, S>; 3],
    /// Pictures from the filtered one, less than zero for those that are shown earlier.
    pub distance: i32,
}

impl<S: Sample> View<'_, S> {
    /// Copies samples that may lie partly outside, where those on the edge go on.
    #[cold]
    fn copy(&self, (x, y): (i32, i32), side: usize, out: &mut [S]) {
        let (last_x, last_y) = (self.width as i32 - 1, self.height as i32 - 1);
        let inside = x.clamp(0, last_x + 1)..(x + side as i32).clamp(0, last_x + 1);
        let left = (inside.start - x).clamp(0, side as i32) as usize;
        for (out, y) in out.chunks_exact_mut(side).zip(y..) {
            let row = &self.samples[y.clamp(0, last_y) as usize * self.stride..][..self.width];
            let samples = &row[inside.start as usize..inside.end as usize];
            let (before, rest) = out.split_at_mut(left);
            let (middle, behind) = rest.split_at_mut(samples.len());
            before.fill(row[0]);
            middle.copy_from_slice(samples);
            behind.fill(row[last_x as usize]);
        }
    }

    /// A block that lies inside.
    #[inline(always)]
    fn at<const SIDE: usize>(&self, (x, y): (usize, usize)) -> Square<SIDE> {
        let mut block = [[0; SIDE]; SIDE];
        for (out, line) in block
            .iter_mut()
            .zip(self.samples[y * self.stride + x..].chunks(self.stride))
        {
            for (out, &sample) in out.iter_mut().zip(line) {
                *out = sample.into() as i16;
            }
        }
        block
    }

    /// A square block at a position moved by a vector. `IS_FAST` promises a processor with AVX2.
    #[inline(always)]
    fn moved<const SIDE: usize, const IS_FAST: bool>(
        &self,
        (x, y): (usize, usize),
        vector: Vector,
        out: &mut Square<SIDE>,
    ) {
        /// Of the largest block with the taps around it.
        const MOST: usize = PART + TAPS - 1;
        let side = SIDE + TAPS - 1;
        let place = |position: usize, part: i32| position as i32 + part.div_euclid(EIGHTHS) - BEFORE as i32;
        let (left, top) = (place(x, vector.x), place(y, vector.y));
        let phases = [vector.x, vector.y].map(|part| part.rem_euclid(EIGHTHS) as usize);
        let is_inside =
            left >= 0 && top >= 0 && left as usize + side <= self.width && top as usize + side <= self.height;
        let mut copy = [S::default(); MOST * MOST];
        let around = if is_inside {
            Around {
                samples: &self.samples[top as usize * self.stride + left as usize..],
                stride: self.stride,
            }
        } else {
            self.copy((left, top), side, &mut copy[..side * side]);
            Around {
                samples: &copy,
                stride: side,
            }
        };
        if IS_FAST {
            // SAFETY: the caller has made sure of AVX2
            unsafe { S::between_faster(around, phases, out) };
        } else {
            between(around, phases, out);
        }
    }
}

#[inline(always)]
fn squared_error<const SIDE: usize>(a: &Square<SIDE>, b: &Square<SIDE>) -> i32 {
    let pairs = a.as_flattened().iter().zip(b.as_flattened());
    pairs.map(|(a, b)| i32::from(a - b) * i32::from(a - b)).sum()
}

#[inline(always)]
fn variance(block: &Square<PART>) -> f32 {
    const COUNT: i32 = (PART * PART) as i32;
    let (mut sum, mut squares) = (0, 0);
    for &sample in block.as_flattened() {
        sum += i32::from(sample);
        squares += i32::from(sample) * i32::from(sample);
    }
    squares as f32 / COUNT as f32 - (sum as f32 / COUNT as f32).powi(2)
}

/// The vector in whole samples with the least sum of absolute differences.
#[inline(always)]
fn search<S: Sample>(
    source: Block<'_, S>,
    neighbour: &View<'_, S>,
    (x, y): (usize, usize),
    starts: impl Iterator<Item = Vector>,
) -> Vector {
    let difference = |vector: (i32, i32), limit: i32| -> i32 {
        let (left, top) = (x as i32 + vector.0, y as i32 + vector.1);
        let is_inside = left >= 0
            && top >= 0
            && left as usize + BLOCK <= neighbour.width
            && top as usize + BLOCK <= neighbour.height;
        if !is_inside || vector.0.abs() > REACH || vector.1.abs() > REACH {
            return i32::MAX;
        }
        let from = &neighbour.samples[top as usize * neighbour.stride + left as usize..];
        let mut sum = 0;
        for (a, b) in source.0.chunks(source.1).zip(from.chunks(neighbour.stride)).take(BLOCK) {
            let (Some(a), Some(b)) = (a.first_chunk::<BLOCK>(), b.first_chunk::<BLOCK>()) else {
                break;
            };
            sum += a.iter().zip(b).map(|(&a, &b)| (a.into() - b.into()).abs()).sum::<i32>();
            if sum >= limit {
                return i32::MAX;
            }
        }
        sum
    };
    let mut best = ((0, 0), difference((0, 0), i32::MAX));
    let look = |vector: (i32, i32), best: &mut ((i32, i32), i32)| {
        let found = difference(vector, best.1);
        let is_better = found < best.1;
        if is_better {
            *best = (vector, found);
        }
        is_better
    };
    for start in starts {
        let whole = |part: i32| (part + EIGHTHS / 2).div_euclid(EIGHTHS);
        look((whole(start.x), whole(start.y)), &mut best);
    }
    for step in WHOLE_STEPS {
        for _ in 0..MAX_ROUNDS {
            let (x, y) = best.0;
            let mut has_moved = false;
            for (down, across) in NEIGHBOURS {
                has_moved |= look((x + across * step, y + down * step), &mut best);
            }
            if !has_moved {
                break;
            }
        }
    }
    Vector {
        x: best.0.0 * EIGHTHS,
        y: best.0.1 * EIGHTHS,
    }
}

/// The best vector around one, and the block there. Errors from `hopeless` on are not looked at more closely, as such parts count for nothing.
#[inline(always)]
fn refined<S: Sample, const IS_FAST: bool>(
    source: &Square<PART>,
    neighbour: &View<'_, S>,
    place: (usize, usize),
    start: Vector,
    hopeless: i32,
) -> Match {
    let mut prediction = [[0; PART]; PART];
    neighbour.moved::<PART, IS_FAST>(place, start, &mut prediction);
    let mut best = Match {
        vector: start,
        error: squared_error(source, &prediction),
        prediction,
    };
    if best.error >= hopeless || best.error == 0 {
        return best;
    }
    for step in [EIGHTHS / 2, EIGHTHS / 4] {
        let centre = best.vector;
        let mut errors = [0; 4];
        for index in 0..=errors.len() {
            // of the diagonal ones only the one between the two better sides
            let index = if index < errors.len() {
                index
            } else {
                4 + 2 * usize::from(errors[3] < errors[2]) + usize::from(errors[1] < errors[0])
            };
            let (down, across) = NEIGHBOURS[index];
            let vector = Vector {
                y: centre.y + down * step,
                x: centre.x + across * step,
            };
            neighbour.moved::<PART, IS_FAST>(place, vector, &mut prediction);
            let error = squared_error(source, &prediction);
            if let Some(known) = errors.get_mut(index) {
                *known = error;
            }
            if error < best.error {
                best = Match {
                    vector,
                    error,
                    prediction,
                };
            }
        }
    }
    best
}

/// Sums of weighted samples of a block, and of the weights.
struct Mean<const SIDE: usize> {
    samples: [[f32; SIDE]; SIDE],
    weights: [[f32; SIDE]; SIDE],
}

impl<const SIDE: usize> Mean<SIDE> {
    #[inline(always)]
    fn new(source: &Square<SIDE>) -> Self {
        Self {
            samples: source.map(|row| row.map(f32::from)),
            weights: [[1.0; SIDE]; SIDE],
        }
    }

    /// Samples count less the more they differ next to `scale`, the inverse of a square.
    #[inline(always)]
    fn add(&mut self, source: &Square<SIDE>, other: &Square<SIDE>, weight: f32, scale: f32) {
        for row in 0..SIDE {
            for column in 0..SIDE {
                let sample = f32::from(other[row][column]);
                let difference = sample - f32::from(source[row][column]);
                // falls like the bell of a normal distribution, but costs no exponential
                let share = (1.0 - difference * difference * scale).max(0.0);
                let weight = weight * share * share;
                self.samples[row][column] += weight * sample;
                self.weights[row][column] += weight;
            }
        }
    }

    #[inline(always)]
    fn write<S: Sample>(&self, out: &mut [S], stride: usize, (x, y): (usize, usize)) {
        for (row, (samples, weights)) in self.samples.iter().zip(&self.weights).enumerate() {
            let Some(out) = out.get_mut((y + row) * stride + x..) else {
                return;
            };
            for ((out, sum), weight) in out.iter_mut().zip(samples).zip(weights) {
                *out = S::of(((sum / weight + 0.5) as i32).clamp(0, S::BRIGHTEST));
            }
        }
    }
}

/// How a part of the picture is found in a neighbour.
struct Match {
    vector: Vector,
    /// Sum of squared differences.
    error: i32,
    prediction: Square<PART>,
}

struct Filter<'a, S> {
    planes: [View<'a, S>; 3],
    neighbours: &'a [Neighbour<'a, S>],
    /// Square of the step of the quantiser.
    step: f32,
    threads: usize,
}

impl<S: Sample> Filter<'_, S> {
    /// The rows of all planes that belong to a row of blocks.
    fn row(&self, top: usize) -> [Vec<S>; 3] {
        #[cfg(target_arch = "x86_64")]
        {
            #[target_feature(enable = "avx2")]
            fn faster<S: Sample>(filter: &Filter<S>, top: usize) -> [Vec<S>; 3] {
                filter.any_row::<true>(top)
            }
            if is_x86_feature_detected!("avx2") {
                // SAFETY: the processor has AVX2
                return unsafe { faster(self, top) };
            }
        }
        self.any_row::<false>(top)
    }

    #[inline(always)]
    fn any_row<const IS_FAST: bool>(&self, top: usize) -> [Vec<S>; 3] {
        let mut out = [0, 1, 2].map(|index| {
            let plane = &self.planes[index];
            let shift = usize::from(index > 0);
            let end = (top + BLOCK) >> shift;
            let place = |row: usize| (row * plane.stride).min(plane.samples.len());
            plane.samples[place(top >> shift)..place(plane.height.min(end))].to_vec()
        });
        let luma = &self.planes[0];
        let mut vectors = vec![Vector::default(); self.neighbours.len()];
        for x in (0..luma.width).step_by(BLOCK) {
            if x + BLOCK <= luma.width && top + BLOCK <= luma.height {
                self.follow(&mut vectors, (x, top));
            }
            for (down, across) in (0..PARTS).flat_map(|down| (0..PARTS).map(move |across| (down, across))) {
                let place = (x + across * PART, top + down * PART);
                if place.0 + PART <= luma.width && place.1 + PART <= luma.height {
                    self.part::<IS_FAST>(place, &vectors, &mut out, top);
                }
            }
        }
        out
    }

    /// Finds a block in all neighbours, beginning with the vectors of the block on its left.
    #[inline(always)]
    fn follow(&self, vectors: &mut [Vector], (x, y): (usize, usize)) {
        let luma = &self.planes[0];
        let source = (&luma.samples[y * luma.stride + x..], luma.stride);
        for (index, neighbour) in self.neighbours.iter().enumerate() {
            let nearer = self.neighbours[..index].iter().zip(&*vectors);
            let nearest_side =
                nearer.max_by_key(|(other, _)| (other.distance * neighbour.distance > 0, other.distance.abs()));
            // motion goes on evenly for so short a time
            let same = nearest_side.map(|(other, vector)| Vector {
                y: vector.y * neighbour.distance / other.distance,
                x: vector.x * neighbour.distance / other.distance,
            });
            let starts = [Some(vectors[index]), same].into_iter().flatten();
            vectors[index] = search(source, &neighbour.planes[0], (x, y), starts);
        }
    }

    #[inline(always)]
    fn part<const IS_FAST: bool>(&self, place: (usize, usize), vectors: &[Vector], out: &mut [Vec<S>; 3], top: usize) {
        const HALF: usize = PART / 2;
        const SAMPLES: f32 = (PART * PART) as f32;
        let small = (place.0 / 2, place.1 / 2);
        let luma = self.planes[0].at::<PART>(place);
        let chroma = [1, 2].map(|plane| self.planes[plane].at::<HALF>(small));
        let detail = variance(&luma);
        let mut luma_mean = Mean::new(&luma);
        let mut chroma_means = chroma.each_ref().map(Mean::new);
        let scale = (self.step * MOST_DIFFERENCE * MOST_DIFFERENCE).recip();
        let hopeless = (self.step * HOPELESS * SAMPLES) as i32;
        for (neighbour, &vector) in self.neighbours.iter().zip(vectors) {
            let found = refined::<S, IS_FAST>(&luma, &neighbour.planes[0], place, vector, hopeless);
            if found.error >= hopeless {
                continue;
            }
            // a neighbour that was coded worse than this picture would blur it
            let sharpness = ((variance(&found.prediction) + 1.0) / (detail + 1.0)).min(1.0);
            let likeness = (-(found.error as f32) / (self.step * USUAL_ERROR * SAMPLES)).exp();
            let distance = 1.0 + LOSS_BY_DISTANCE * (neighbour.distance.abs() - 1) as f32;
            let weight = WEIGHT * sharpness * sharpness * likeness / distance;
            luma_mean.add(&luma, &found.prediction, weight, scale);
            let halved = Vector {
                y: found.vector.y / 2,
                x: found.vector.x / 2,
            };
            for ((mean, source), plane) in chroma_means.iter_mut().zip(&chroma).zip(&neighbour.planes[1..]) {
                let mut prediction = [[0; HALF]; HALF];
                plane.moved::<HALF, IS_FAST>(small, halved, &mut prediction);
                mean.add(source, &prediction, weight, scale);
            }
        }
        luma_mean.write(&mut out[0], self.planes[0].stride, (place.0, place.1 - top));
        for ((mean, out), plane) in chroma_means.iter().zip(&mut out[1..]).zip(&self.planes[1..]) {
            mean.write(out, plane.stride, (small.0, small.1 - top / 2));
        }
    }

    fn run(&self) -> [Vec<S>; 3] {
        let tops = (0..self.planes[0].height).step_by(BLOCK).collect();
        let rows = share::map(tops, self.threads, |top| self.row(top));
        let mut out = self.planes.map(|plane| Vec::with_capacity(plane.samples.len()));
        for row in rows {
            for (out, row) in out.iter_mut().zip(row) {
                out.extend(row);
            }
        }
        out
    }
}

/// The planes of a picture (4:2:0) averaged with its neighbours, the nearest first, with the same distances of rows. Differences far above
/// `step`, that of the quantiser in samples, are not taken for noise.
pub fn steadied<S: Sample>(
    planes: [View<'_, S>; 3],
    neighbours: &[Neighbour<'_, S>],
    step: f32,
    threads: usize,
) -> [Vec<S>; 3] {
    let filter = Filter {
        planes,
        neighbours,
        step: step * step,
        threads,
    };
    filter.run()
}

#[cfg(test)]
mod tests;
