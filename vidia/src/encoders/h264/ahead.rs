//! A look at the pictures that wait: how much of what a macroblock loses is lost again in the pictures predicted from it.
//!
//! With the squared error `d` that a sample is allowed when nothing depends on it, a macroblock that counts `w` times gets the error `d / w`.
//! Another one that is predicted from it with the innovation `s`, the squared difference that is new in it, and with its own weight `v` pays for
//! an error `e` in its reference with `log2(s + e) / 2` bits for each sample. The derivative of the sum of errors and weighted bits gives
//! `d / (s + e)`, which with `e = d / v` is `v / (1 + v * s / d)`: the share it adds to the weight of its reference. When nothing is new the error is
//! taken over as it is. The mean of two references carries a quarter of the error of each.

mod cuts;

use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
    thread,
};

use super::{
    group::LARGEST,
    motion::QUARTER,
    picture::{LUMA, MB, Picture},
    reference::Reference,
    weights::Weights,
};
use crate::encoders::common::kernels::{Block, average, differences_16x16, sad};

/// Pictures looked at behind those that are coded next.
pub(super) const AHEAD: usize = 16;
/// Pictures whose planes between the samples, by far the largest part, are kept.
const KEPT_PLANES: i64 = LARGEST as i64 + 1;
const HALF_MB: usize = MB / 2;
const STEPS: [i32; 4] = [8, 4, 2, 1];
/// The first one for macroblocks with less than these differences.
const NEAR_STEPS: usize = 2;
const FAR_DIFFERENCES: u32 = 12 * (HALF_MB * HALF_MB) as u32;
const MAX_MOVES: usize = 16;
const CROSS: [Vector; 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];
/// Price of a sample of distance to the vector of the neighbour, in sums of differences.
const DISTANCE_PRICE: u32 = 1;
/// Squared differences of a macroblock that no finer vector is worth.
const NOTHING_NEW: f32 = 256.0;
/// The innovation gathers in a few frequencies, so its mean counts less than the derivation gives. Both found by the sizes at equal quality.
const INNOVATION_SHARE: f32 = 0.25;
const INNOVATION_POWER: f32 = 0.6;

/// In whole samples of a picture in half size or in quarters of the full one.
type Vector = (i32, i32);

/// A picture with its luma in half size.
struct Scene {
    picture: Arc<Picture>,
    reference: OnceLock<Reference>,
    half: Vec<u8>,
    mb_width: usize,
    mb_height: usize,
}

fn block(plane: &[u8], stride: usize, x: usize, y: usize) -> impl Iterator<Item = &[u8]> {
    plane[y * stride + x..].chunks(stride)
}

impl Scene {
    fn new(picture: &Arc<Picture>) -> Self {
        let (width, height) = (picture.stride(LUMA), picture.rows(LUMA));
        let luma = &picture.planes[LUMA];
        let mut half = Vec::with_capacity(width * height / 4);
        for rows in luma.chunks_exact(2 * width) {
            let (above, below) = rows.split_at(width);
            let pairs = above.as_chunks::<2>().0.iter().zip(below.as_chunks::<2>().0);
            half.extend(pairs.map(|(&[a, b], &[c, d])| {
                ((u16::from(a) + u16::from(b) + u16::from(c) + u16::from(d) + 2) >> 2) as u8
            }));
        }
        Self {
            picture: Arc::clone(picture),
            reference: OnceLock::new(),
            half,
            mb_width: picture.mb_width,
            mb_height: picture.mb_height,
        }
    }

    fn reference(&self) -> &Reference {
        self.reference.get_or_init(|| Reference::new(&self.picture))
    }

    /// The place of a macroblock moved by a vector, when it is inside of the picture of half size.
    fn moved(&self, (mbx, mby): (usize, usize), vector: Vector) -> Option<(usize, usize)> {
        let side = HALF_MB;
        let x = (mbx * side).checked_add_signed(vector.0 as isize)?;
        let y = (mby * side).checked_add_signed(vector.1 as isize)?;
        (x + side <= self.mb_width * side && y + side <= self.mb_height * side).then_some((x, y))
    }

    /// The best vector in the picture of half size.
    fn search(&self, reference: &Self, place: (usize, usize), starts: [Vector; 3]) -> Vector {
        let stride = self.mb_width * HALF_MB;
        let expected = starts[0];
        let own = &self.half[(place.1 * stride + place.0) * HALF_MB..];
        let cost = |vector: Vector| {
            let (x, y) = self.moved(place, vector)?;
            let other = &reference.half[y * stride + x..];
            let distance = vector.0.abs_diff(expected.0) + vector.1.abs_diff(expected.1);
            let differences = sad((own, stride), (other, stride), (HALF_MB, HALF_MB), u32::MAX);
            Some(differences + DISTANCE_PRICE * distance)
        };
        let mut best = ((0, 0), cost((0, 0)).unwrap_or(u32::MAX));
        let look = |vector: Vector, best: &mut (Vector, u32)| {
            if let Some(cost) = cost(vector)
                && cost < best.1
            {
                *best = (vector, cost);
            }
        };
        for start in starts {
            look(start, &mut best);
        }
        let first = if best.1 < FAR_DIFFERENCES { NEAR_STEPS } else { 0 };
        for &step in &STEPS[first..] {
            for _ in 0..MAX_MOVES {
                let centre = best.0;
                for (dx, dy) in CROSS {
                    look((centre.0 + dx * step, centre.1 + dy * step), &mut best);
                }
                if best.0 == centre {
                    break;
                }
            }
        }
        best.0
    }
}

/// The macroblock moved by a vector in quarters of a sample.
fn prediction<'a>(
    reference: &'a Reference,
    place: (usize, usize),
    vector: Vector,
    scratch: &'a mut [u8; MB * MB],
) -> Block<'a> {
    reference.luma(place.0 * MB, place.1 * MB, vector, (MB, MB), scratch)
}

/// The best vector in quarters around one of the picture in half size.
fn refine(reference: &Reference, own: &[u8; MB * MB], place: (usize, usize), vector: Vector) -> Option<Found> {
    let look = |vector: Vector| {
        reference.reaches(place.0, place.1, vector).then(|| Found {
            vector,
            innovation: innovation(own, prediction(reference, place, vector, &mut [0; MB * MB])),
        })
    };
    let start = (2 * QUARTER * vector.0, 2 * QUARTER * vector.1);
    let mut best = look(start).or_else(|| look((0, 0)))?;
    for step in [QUARTER, QUARTER / 2, 1] {
        if best.innovation < NOTHING_NEW {
            break;
        }
        let centre = best.vector;
        for (dx, dy) in CROSS {
            if let Some(found) = look((centre.0 + dx * step, centre.1 + dy * step))
                && found.innovation < best.innovation
            {
                best = found;
            }
        }
    }
    Some(best)
}

#[derive(Clone, Copy)]
struct Found {
    vector: Vector,
    innovation: f32,
}

/// Squared differences without that of the means, which costs next to nothing.
fn innovation(own: &[u8; MB * MB], other: Block) -> f32 {
    let (sum, squares) = differences_16x16((own, MB), other);
    squares as f32 - (sum as f32).powi(2) / (MB * MB) as f32
}

/// Where a macroblock comes from.
#[derive(Debug, Clone, Copy)]
struct Origin {
    /// Vectors into both references in quarters, and the share of their error that it takes over.
    vectors: [Vector; 2],
    shares: [f32; 2],
    /// Squared error for each sample that is new.
    innovation: f32,
}

/// A picture of the window with the positions of what it is predicted from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Step {
    pub(super) number: i64,
    pub(super) references: [Option<i64>; 2],
}

struct Origins {
    of: Vec<Origin>,
    /// The picture is brighter or darker than its reference.
    faded: bool,
}

#[derive(Default)]
pub(super) struct Ahead {
    scenes: HashMap<i64, Scene>,
    origins: HashMap<Step, Origins>,
}

impl Ahead {
    pub(super) fn add(&mut self, number: i64, picture: &Arc<Picture>) {
        self.scenes.insert(number, Scene::new(picture));
    }

    /// Whether something else is shown from the picture `number` on. A single picture between two that are alike, a flash, is no cut.
    pub(super) fn is_cut(&self, number: i64) -> bool {
        let differ = |number: i64, before: i64| {
            let [own, other] = [number, before].map(|number| self.scenes.get(&number));
            own.zip(other).map(|(own, other)| cuts::differ(own, other))
        };
        differ(number, number - 1) == Some(true)
            && differ(number, number - 2) != Some(false)
            && differ(number + 1, number - 1) != Some(false)
    }

    /// Forgets the pictures before `number`.
    pub(super) fn forget(&mut self, number: i64) {
        self.scenes.retain(|&known, _| known >= number);
        self.origins.retain(|step, _| step.number >= number);
    }

    fn find_origins(&mut self, steps: &[Step], threads: usize) {
        let missing: Vec<Step> = steps
            .iter()
            .copied()
            .filter(|step| !self.origins.contains_key(step))
            .collect();
        for steps in missing.chunks(threads.max(1)) {
            let this = &*self;
            let mut found: Vec<Option<Origins>> = steps.iter().map(|_| None).collect();
            thread::scope(|scope| {
                for (&step, found) in steps.iter().zip(&mut found) {
                    scope.spawn(move || *found = this.origins_of(step));
                }
            });
            let found = steps.iter().zip(found);
            self.origins
                .extend(found.filter_map(|(&step, origins)| Some((step, origins?))));
            // the steps go forward, so pictures far behind them are not compared again
            let last = steps.iter().map(|step| step.number).max().unwrap_or_default();
            for (&number, scene) in &mut self.scenes {
                if number + KEPT_PLANES <= last {
                    scene.reference = OnceLock::new();
                }
            }
        }
    }

    fn origins_of(&self, step: Step) -> Option<Origins> {
        let own = self.scenes.get(&step.number)?;
        let references = step.references.map(|number| self.scenes.get(&number?));
        // only a picture that lies behind its reference may have weights
        let weights = match references {
            [Some(before), None] => Weights::find(&own.picture, &before.picture),
            _ => None,
        };
        let weighted = weights.and_then(|weights| Some(references[0]?.reference().with_weights(&weights)));
        let gain = weights.map_or(1.0, |weights| weights.luma_scale().powi(2));
        let vectors = references.map(|reference| reference.map(|reference| Self::vectors(own, reference)));
        let count = own.mb_width * own.mb_height;
        let origin = |index: usize| {
            let place = (index % own.mb_width, index / own.mb_width);
            let block = own.picture.block(LUMA, place.0, place.1);
            let samples = |list: usize| {
                let weighted = weighted.as_ref();
                references[list].map(|reference| weighted.unwrap_or_else(|| reference.reference()))
            };
            let found = [0, 1].map(|list| refine(samples(list)?, &block, place, vectors[list].as_ref()?[index]));
            let variance = innovation(&block, (&[0; MB * MB], MB));
            let mut best = Origin {
                vectors: found.map(|found| found.map_or((0, 0), |found| found.vector)),
                shares: [0.0; 2],
                innovation: variance,
            };
            for (list, found) in found.iter().enumerate() {
                if let Some(found) = found
                    && found.innovation <= best.innovation
                {
                    best.innovation = found.innovation;
                    best.shares = [0.0; 2];
                    best.shares[list] = gain;
                }
            }
            if let ([Some(one), Some(other)], [Some(before), Some(behind)]) = (found, [0, 1].map(samples)) {
                let (mut mean, mut scratch) = ([0; MB * MB], [[0; MB * MB]; 2]);
                let [first, second] = &mut scratch;
                let one = prediction(before, place, one.vector, first);
                let other = prediction(behind, place, other.vector, second);
                average(one, other, (MB, MB), &mut mean);
                let innovation = innovation(&block, (&mean, MB));
                if innovation < best.innovation {
                    best.innovation = innovation;
                    best.shares = [0.25; 2];
                }
            }
            // the less a picture explains of another one, the more is coded from the samples around instead
            let explained = 1.0 - best.innovation / variance.max(1.0);
            best.shares = best.shares.map(|share| share * explained.max(0.0));
            best.innovation /= (MB * MB) as f32;
            best
        };
        Some(Origins {
            of: (0..count).map(origin).collect(),
            faded: weights.is_some(),
        })
    }

    fn vectors(own: &Scene, reference: &Scene) -> Vec<Vector> {
        let width = own.mb_width;
        let mut vectors: Vec<Vector> = Vec::with_capacity(width * own.mb_height);
        for index in 0..width * own.mb_height {
            let place = (index % width, index / width);
            let known = |back: usize| {
                let at = index.checked_sub(back)?;
                vectors.get(at).copied()
            };
            let starts = [known(1), known(width), known(width - 1)].map(Option::unwrap_or_default);
            vectors.push(own.search(reference, place, starts));
        }
        vectors
    }

    /// How often the error of every macroblock of the pictures of a window counts; `steps` are in the order of coding, `allowed` is the squared
    /// error of a sample that counts once.
    pub(super) fn weights(&mut self, steps: &[Step], allowed: f32, threads: usize) -> HashMap<i64, Vec<f32>> {
        self.find_origins(steps, threads);
        let mut weights: HashMap<i64, Vec<f32>> = HashMap::new();
        for step in steps {
            if let Some(scene) = self.scenes.get(&step.number) {
                weights.insert(step.number, vec![1.0; scene.mb_width * scene.mb_height]);
            }
        }
        let mut faded: Vec<i64> = Vec::new();
        for step in steps.iter().rev() {
            let (Some(own), Some(origins)) = (weights.get(&step.number).cloned(), self.origins.get(step)) else {
                continue;
            };
            if origins.faded {
                faded.extend(std::iter::once(step.number).chain(step.references[0]));
            }
            let width = self.scenes[&step.number].mb_width;
            for (list, number) in step.references.iter().enumerate() {
                let Some(target) = number.and_then(|number| weights.get_mut(&number)) else {
                    continue;
                };
                for (index, (origin, own)) in origins.of.iter().zip(&own).enumerate() {
                    let innovation = INNOVATION_SHARE * origin.innovation / allowed;
                    let share = origin.shares[list];
                    let taken = share * own / (share.max(1.0) + own * innovation).powf(INNOVATION_POWER);
                    if taken > 0.0 {
                        spread(
                            target,
                            width,
                            (index % width, index / width),
                            origin.vectors[list],
                            taken,
                        );
                    }
                }
            }
        }
        for number in faded {
            if let Some(weights) = weights.get_mut(&number) {
                level(weights);
            }
        }
        weights
    }
}

/// Gives all macroblocks the same weight. In a fade, errors that are not coded again hardly stay where they are, and single weights cost more than
/// they save.
fn level(weights: &mut [f32]) {
    let mean = weights.iter().map(|weight| weight.log2()).sum::<f32>() / weights.len() as f32;
    weights.fill(mean.exp2());
}

/// Adds to the weights of the up to four macroblocks under a moved one.
fn spread(weights: &mut [f32], width: usize, (mbx, mby): (usize, usize), vector: Vector, taken: f32) {
    let height = weights.len() / width;
    let side = MB as i32;
    let (x, y) = (
        mbx as i32 * side + (vector.0 + QUARTER / 2).div_euclid(QUARTER),
        mby as i32 * side + (vector.1 + QUARTER / 2).div_euclid(QUARTER),
    );
    let (right, below) = (x.rem_euclid(side), y.rem_euclid(side));
    for (dy, rows) in [(0, side - below), (1, below)] {
        for (dx, columns) in [(0, side - right), (1, right)] {
            // what lies outside is repeated from the edge
            let column = (x.div_euclid(side) + dx).clamp(0, width as i32 - 1) as usize;
            let row = (y.div_euclid(side) + dy).clamp(0, height as i32 - 1) as usize;
            weights[row * width + column] += taken * (rows * columns) as f32 / (side * side) as f32;
        }
    }
}
