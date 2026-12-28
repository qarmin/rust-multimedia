//! Looks at the pictures that wait to be coded: how much of the error of a block comes back in the blocks that are predicted from it, and so how
//! much finer than others it should be coded.
//!
//! A block that nothing is predicted from may have the squared error `d` for each sample. One with the weight `w`, whose error counts `w` times,
//! is coded with `d / w`. A block with the weight `v` that is predicted from it finds the error `e` of its reference besides what is new in it, `s`
//! for each sample. It needs `log2((s + e) / (d / v)) / 2` bits a sample to come down to its own error, and a small change of `e` changes the
//! weighted sum of errors and bits by `d / (s + e)`, or `v / (1 + v * s / d)` when `e` is what the block itself may have. That is what the weight of
//! the reference grows by. Two references that are averaged contribute a quarter of their error each.

use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
};

use crate::{
    decoders::common::parallel,
    encoders::hevc::engine::{
        frame::ZONE_LOG2, kernels, picture::Planes, pixel::Pixel, plan::Step, reference::RefPlane,
    },
};

/// Blocks of 16x16 samples are looked at in half size.
const BLOCK: usize = 8;
const AREA: usize = BLOCK * BLOCK;
const BLOCK_LOG2: usize = 4;
/// Blocks along the side of a zone.
const IN_ZONE: usize = 1 << (ZONE_LOG2 - BLOCK_LOG2);
const QUARTERS: i32 = 4;
/// Steps of the search in quarters of a sample of the picture in half size.
const WHOLE_STEPS: [i32; 4] = [32, 16, 8, 4];
/// The first one for blocks that differ by less than this for each sample.
const NEAR_STEPS: usize = 2;
const FAR_COST: f64 = 12.0;
const FINE_STEPS: [i32; 2] = [2, 1];
const MAX_MOVES: usize = 16;
const CROSS: [Vector; 4] = [[-1, 0], [1, 0], [0, -1], [0, 1]];
/// How far a block may lie outside of the picture, in samples of the half size.
const OUTSIDE: i32 = 8;
/// Sums of differences for each quarter sample between a vector and that of the block before.
const DISTANCE_PRICE: f64 = 0.5;
/// What is new gathers in a few frequencies, so its mean counts less than the derivation says; found by sizes at equal quality.
const NEWS_SHARE: f32 = 0.5;
const NEWS_POWER: f32 = 0.6;
/// Share of the error that each of two averaged references leaves.
const HALF_OF_TWO: f32 = 0.25;

/// The same for bits, which makes predicted sizes right for all quantisers but the coarsest.
const BITS_SHARE: f32 = 0.3;
/// Of the headers.
const PICTURE_BITS: f64 = 100.0;

type Vector = [i32; 2];

/// Luma of a picture in half size and with 8 bits.
struct Scene {
    samples: Vec<u8>,
    /// Blocks in a row and in a column.
    columns: usize,
    rows: usize,
    reference: OnceLock<RefPlane<u8>>,
}

impl Scene {
    fn new<S: Pixel>(planes: &Planes<S>, width: usize) -> Self {
        let luma = &planes[0];
        let height = luma.len() / width;
        let (columns, rows) = (width.div_ceil(2 * BLOCK), height.div_ceil(2 * BLOCK));
        let mut samples = Vec::with_capacity(columns * rows * AREA);
        for pair in luma.chunks_exact(2 * width) {
            let (above, below) = pair.split_at(width);
            let pairs = above.as_chunks::<2>().0.iter().zip(below.as_chunks::<2>().0);
            samples.extend(pairs.map(|(&[a, b], &[c, d])| S::mean_byte([a, b, c, d])));
            let last = samples.last().copied().unwrap_or(0);
            samples.resize(samples.len().next_multiple_of(columns * BLOCK), last);
        }
        while samples.len() < columns * rows * AREA {
            samples.extend_from_within(samples.len() - columns * BLOCK..);
        }
        Self {
            samples,
            columns,
            rows,
            reference: OnceLock::new(),
        }
    }

    fn stride(&self) -> usize {
        self.columns * BLOCK
    }

    fn reference(&self) -> &RefPlane<u8> {
        self.reference
            .get_or_init(|| RefPlane::luma(&self.samples, self.stride()))
    }

    fn block(&self, column: usize, row: usize) -> (&[u8], usize) {
        let stride = self.stride();
        (&self.samples[(row * stride + column) * BLOCK..], stride)
    }

    /// The best vector into another picture, in quarters of a sample.
    fn search(&self, (column, row): (usize, usize), reference: &RefPlane<u8>, starts: [Vector; 3]) -> Vector {
        let own = self.block(column, row);
        let (x, y) = ((column * BLOCK) as i32, (row * BLOCK) as i32);
        let ends = [self.columns, self.rows].map(|blocks| (blocks * BLOCK) as i32 + OUTSIDE);
        let expected = starts[0];
        let look = |vector: Vector, best: &mut (Vector, f64)| {
            let reaches = [x, y].iter().zip(vector).zip(ends).all(|((&at, part), end)| {
                let start = at + part.div_euclid(QUARTERS);
                start >= -OUTSIDE - BLOCK as i32 && start < end
            });
            if !reaches {
                return;
            }
            let (one, other) = reference.near_quarter(x, y, vector);
            let one = (one, reference.stride);
            let difference = match other {
                None => kernels::difference(own, one, (BLOCK, BLOCK)),
                Some(other) => {
                    let blocks = [Some(one), Some((other, reference.stride)), None];
                    kernels::difference_to_mean(own, blocks, (BLOCK, BLOCK))
                }
            };
            let distance = (vector[0] - expected[0]).abs() + (vector[1] - expected[1]).abs();
            let cost = f64::from(difference) + DISTANCE_PRICE * f64::from(distance);
            if cost < best.1 {
                *best = (vector, cost);
            }
        };
        let mut best = ([0, 0], f64::MAX);
        look([0, 0], &mut best);
        for start in starts {
            look(start.map(|part| part & -QUARTERS), &mut best);
        }
        let first = if best.1 < FAR_COST * AREA as f64 { NEAR_STEPS } else { 0 };
        for &step in &WHOLE_STEPS[first..] {
            for _ in 0..MAX_MOVES {
                let centre = best.0;
                for [dx, dy] in CROSS {
                    look([centre[0] + dx * step, centre[1] + dy * step], &mut best);
                }
                if best.0 == centre {
                    break;
                }
            }
        }
        for step in FINE_STEPS {
            let centre = best.0;
            for [dx, dy] in CROSS {
                look([centre[0] + dx * step, centre[1] + dy * step], &mut best);
            }
        }
        best.0
    }
}

fn predict(reference: &RefPlane<u8>, at: (i32, i32), vector: Vector) -> [u8; AREA] {
    let stride = reference.stride;
    let (one, other) = reference.near_quarter(at.0, at.1, vector);
    let other = other.unwrap_or(one);
    let mut samples = [0; AREA];
    let rows = one.chunks(stride).zip(other.chunks(stride));
    for (samples, (one, other)) in samples.as_chunks_mut::<BLOCK>().0.iter_mut().zip(rows) {
        for ((sample, &one), &other) in samples.iter_mut().zip(one).zip(other) {
            *sample = one.midpoint(other);
        }
    }
    samples
}

/// Squared error of a sample when the means of both blocks are made equal, which costs next to nothing.
fn news(own: (&[u8], usize), prediction: &[u8; AREA]) -> f32 {
    let (mut sum, mut squares) = (0, 0);
    for (own, prediction) in own.0.chunks(own.1).zip(prediction.as_chunks::<BLOCK>().0) {
        for (&own, &prediction) in own.iter().zip(prediction) {
            let difference = i32::from(own) - i32::from(prediction);
            sum += difference;
            squares += difference * difference;
        }
    }
    (squares as f32 - (sum * sum) as f32 / AREA as f32) / AREA as f32
}

/// Where a block comes from.
#[derive(Clone, Copy, Default)]
struct Origin {
    /// Into both references, and the share of their error that the block takes over.
    vectors: [Vector; 2],
    shares: [f32; 2],
    /// Squared error for each sample that no reference explains.
    news: f32,
}

/// Knows the pictures from the last coded reference on.
#[derive(Default)]
pub struct Ahead {
    scenes: HashMap<usize, Scene>,
    origins: HashMap<Step, Vec<Origin>>,
}

impl Ahead {
    /// Forgets the pictures before one.
    pub fn forget(&mut self, display: usize) {
        self.scenes.retain(|&known, _| known >= display);
        self.origins.retain(|step, _| step.display >= display);
    }

    /// Takes in pictures; those it knows already cost nothing.
    pub fn add<'a, S: Pixel>(
        &mut self,
        pictures: impl Iterator<Item = (&'a Step, &'a Arc<Planes<S>>)>,
        width: usize,
        threads: usize,
    ) {
        let new: Vec<(usize, Arc<Planes<S>>)> = pictures
            .filter(|(step, _)| !self.scenes.contains_key(&step.display))
            .map(|(step, planes)| (step.display, Arc::clone(planes)))
            .collect();
        let found = parallel::map(threads, new, |(display, planes)| (display, Scene::new(&planes, width)));
        self.scenes.extend(found);
    }

    fn origins_of(&self, step: Step) -> Vec<Origin> {
        let own = &self.scenes[&step.display];
        let references = step.refs.map(|display| Some(self.scenes.get(&display?)?.reference()));
        let mut origins: Vec<Origin> = Vec::with_capacity(own.columns * own.rows);
        for index in 0..own.columns * own.rows {
            let (column, row) = (index % own.columns, index / own.columns);
            let at = ((column * BLOCK) as i32, (row * BLOCK) as i32);
            let block = own.block(column, row);
            let alone = news(block, &[0; AREA]);
            let mut origin = Origin {
                news: alone,
                ..Origin::default()
            };
            let predictions: [Option<[u8; AREA]>; 2] = std::array::from_fn(|list| {
                let reference = references[list]?;
                let known = |back: usize| {
                    let origin = index.checked_sub(back).and_then(|index| origins.get(index));
                    origin.map_or([0, 0], |origin| origin.vectors[list])
                };
                let vector = own.search(
                    (column, row),
                    reference,
                    [known(1), known(own.columns), known(own.columns - 1)],
                );
                origin.vectors[list] = vector;
                let prediction = predict(reference, at, vector);
                let news = news(block, &prediction);
                if news < origin.news {
                    origin.news = news;
                    origin.shares = std::array::from_fn(|other| if other == list { 1.0 } else { 0.0 });
                }
                Some(prediction)
            });
            if let [Some(one), Some(other)] = &predictions {
                let mean = std::array::from_fn(|index| one[index].midpoint(other[index]));
                let news = news(block, &mean);
                if news < origin.news {
                    origin.news = news;
                    origin.shares = [HALF_OF_TWO; 2];
                }
            }
            // the less other pictures explain, the more likely is a prediction from the samples around
            let explained = 1.0 - origin.news / alone.max(1.0);
            origin.shares = origin.shares.map(|share| share * explained.max(0.0));
            origins.push(origin);
        }
        origins
    }

    /// Finds where the blocks of pictures come from, which has to be done before the methods below are called.
    pub fn compare(&mut self, steps: &[Step], threads: usize) {
        let missing: Vec<Step> = steps
            .iter()
            .copied()
            .filter(|step| !self.origins.contains_key(step))
            .collect();
        let found = parallel::map(threads, missing, |step| (step, self.origins_of(step)));
        self.origins.extend(found);
    }

    /// The weights of the blocks of the pictures of `steps`, which are in the order of coding. `allowed` is the squared error for each sample of a
    /// block that nothing is predicted from.
    pub fn weigh(&self, steps: &[Step], allowed: f32) -> HashMap<usize, Vec<f32>> {
        let blocks = |display: usize| self.scenes[&display].columns * self.scenes[&display].rows;
        let mut weights: HashMap<usize, Vec<f32>> = steps
            .iter()
            .map(|step| (step.display, vec![1.0; blocks(step.display)]))
            .collect();
        for step in steps.iter().rev() {
            let own = weights[&step.display].clone();
            let columns = self.scenes[&step.display].columns;
            for (list, display) in step.refs.iter().enumerate() {
                let Some(target) = display.and_then(|display| weights.get_mut(&display)) else {
                    continue;
                };
                for (index, (origin, weight)) in self.origins[step].iter().zip(&own).enumerate() {
                    let news = NEWS_SHARE * origin.news / allowed;
                    let added = origin.shares[list] * weight / (1.0 + weight * news).powf(NEWS_POWER);
                    if added > 0.0 {
                        spread(
                            target,
                            columns,
                            (index % columns, index / columns),
                            origin.vectors[list],
                            added,
                        );
                    }
                }
            }
        }
        weights
    }

    /// About how many bits a picture takes when its blocks have these weights.
    pub fn bits(&self, step: &Step, weights: &[f32], allowed: f32) -> f64 {
        let blocks = self.origins[step].iter().zip(weights);
        let levels: f32 = blocks
            .map(|(origin, weight)| (1.0 + BITS_SHARE * origin.news * weight / allowed).log2())
            .sum();
        // half a bit for each of its samples, which are four times those of the half size
        PICTURE_BITS + f64::from(levels) * (2 * AREA) as f64
    }

    /// Mean logarithm of the weights of the blocks of every zone.
    pub fn by_zone(&self, display: usize, weights: &[f32], width: usize, height: usize) -> Vec<f32> {
        let columns = self.scenes[&display].columns;
        let zones = (width.div_ceil(1 << ZONE_LOG2), height.div_ceil(1 << ZONE_LOG2));
        let mean = |index: usize| {
            let (left, top) = (index % zones.0 * IN_ZONE, index / zones.0 * IN_ZONE);
            let rows = weights.chunks_exact(columns).skip(top).take(IN_ZONE);
            let blocks = rows.flat_map(|row| row.iter().skip(left).take(IN_ZONE));
            let (sum, count) = blocks.fold((0.0, 0.0), |(sum, count), weight| (sum + weight.log2(), count + 1.0));
            sum / count
        };
        (0..zones.0 * zones.1).map(mean).collect()
    }
}

/// Adds to the weights of the up to four blocks under a moved one.
fn spread(weights: &mut [f32], columns: usize, (column, row): (usize, usize), vector: Vector, added: f32) {
    let side = BLOCK as i32;
    let [x, y] = [(column, vector[0]), (row, vector[1])]
        .map(|(place, part)| place as i32 * side + (part + QUARTERS / 2).div_euclid(QUARTERS));
    let last = [columns, weights.len() / columns].map(|blocks| blocks as i32 - 1);
    let (right, below) = (x.rem_euclid(side), y.rem_euclid(side));
    for (dy, height) in [(0, side - below), (1, below)] {
        for (dx, width) in [(0, side - right), (1, right)] {
            // samples outside of the picture repeat those at its edge
            let column = (x.div_euclid(side) + dx).clamp(0, last[0]) as usize;
            let row = (y.div_euclid(side) + dy).clamp(0, last[1]) as usize;
            weights[row * columns + column] += added * (width * height) as f32 / AREA as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 64;
    const HEIGHT: usize = 48;
    const BLOCKS: usize = WIDTH * HEIGHT / 256;
    const STEPS: [Step; 3] = [
        Step {
            display: 0,
            refs: [None, None],
        },
        Step {
            display: 2,
            refs: [Some(0), None],
        },
        Step {
            display: 1,
            refs: [Some(0), Some(2)],
        },
    ];

    fn picture(sample: impl Fn(usize, usize) -> u8) -> Arc<Planes<u8>> {
        let luma = (0..WIDTH * HEIGHT).map(|index| sample(index % WIDTH, index / WIDTH));
        Arc::new([luma.collect(), Vec::new(), Vec::new()])
    }

    /// Something that no part of another picture looks like.
    fn texture(x: usize, y: usize) -> u8 {
        let (x, y) = (x / 2, y / 2);
        ((x * x * 7 + y * y * 13 + x * y * 5) % 251) as u8
    }

    fn weights(pictures: &[Arc<Planes<u8>>; 3]) -> HashMap<usize, Vec<f32>> {
        let mut ahead = Ahead::default();
        ahead.add(STEPS.iter().zip([&pictures[0], &pictures[2], &pictures[1]]), WIDTH, 2);
        ahead.compare(&STEPS, 2);
        ahead.weigh(&STEPS, 4.0)
    }

    #[test]
    fn a_picture_that_stays_counts_for_all_that_repeat_it() {
        let still = picture(texture);
        let weights = weights(&[still.clone(), still.clone(), still]);
        assert_eq!(weights[&1], [1.0; BLOCKS]);
        assert!(weights[&0].iter().all(|&weight| weight > 2.0));
    }

    #[test]
    fn a_picture_that_nothing_repeats_counts_once() {
        let flat = picture(|_, _| 90);
        let weights = weights(&[picture(texture), flat.clone(), flat]);
        assert_eq!(weights[&0], [1.0; BLOCKS]);
    }

    #[test]
    fn weight_goes_where_the_vector_points() {
        let mut weights = vec![1.0; 12];
        spread(&mut weights, 4, (1, 1), [4 * 4, 0], 1.0);
        assert_eq!(weights[4..8], [1.0, 1.5, 1.5, 1.0]);
        spread(&mut weights, 4, (0, 0), [-4 * 80, -4 * 80], 1.0);
        assert_eq!(weights[0], 2.0);
    }
}
