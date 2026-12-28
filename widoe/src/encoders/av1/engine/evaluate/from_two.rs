//! What a block costs when it is predicted from the average of two pictures.

use super::{MOST_PLACES, Way};
use crate::encoders::{
    av1::engine::{
        between::{Between, NearSamples},
        block::Coder,
        candidates::Candidates,
        motion::{Area, Prediction, SIDE, Samples, Vector, average},
        picture::ReferencePlane,
        pixel::Pixel,
        shape::Shape,
        syntax::{InterMode, Source},
    },
    common::kernels::Block,
};

/// The vectors of a pair are moved by a quarter of a sample, in eighths.
const FINE_STEP: i32 = 2;
const SIDES: [(i32, i32); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];
/// Pairs this many times as expensive as the best prediction from one picture are not made better.
const HOPELESS: f32 = 1.1;

/// Predictions from both pictures, kept for other pairs.
struct Halves<'a, S> {
    planes: [&'a ReferencePlane<S>; 2],
    between: Option<[&'a Between<S>; 2]>,
    source: Block<'a, S>,
    area: Area,
    known: Vec<(usize, Vector)>,
    /// Those of `known` and room for more.
    samples: Vec<Box<Samples>>,
    near: Vec<Box<NearSamples<S>>>,
}

impl<S: Pixel> Halves<'_, S> {
    fn of(&mut self, index: usize, vector: Vector, room: &mut Prediction<S>) -> usize {
        if let Some(known) = self.known.iter().position(|half| *half == (index, vector)) {
            return known;
        }
        let place = self.known.len();
        self.known.push((index, vector));
        if let Some(between) = self.between {
            if place == self.near.len() {
                self.near.push(Box::new([S::default(); SIDE * SIDE]));
            }
            between[index].predict(self.planes[index], self.area, vector, &mut self.near[place]);
            return place;
        }
        if place == self.samples.len() {
            self.samples.push(Box::new([0; SIDE * SIDE]));
        }
        room.half(self.planes[index], self.area, vector, &mut self.samples[place]);
        place
    }

    fn difference(&mut self, vectors: [Vector; 2], prediction: &mut Prediction<S>) -> f32 {
        let [a, b] = [0, 1].map(|index| self.of(index, vectors[index], prediction));
        if self.between.is_some() {
            let [a, b] = [a, b].map(|place| (&self.near[place][..], SIDE));
            return S::satd_of_average(self.source, a, b, self.area.size()) as f32;
        }
        average(
            &self.samples[a],
            &self.samples[b],
            self.area.size(),
            &mut prediction.samples,
        );
        S::satd(self.source, prediction.block(), self.area.size()) as f32
    }
}

impl<S: Pixel> Coder<'_, S> {
    /// Adds the ways to predict a block from the pictures `refs`, in which `found` were the best vectors for each alone.
    pub(super) fn compound_ways(
        &mut self,
        place: (usize, usize),
        shape: Shape,
        refs: [u8; 2],
        found: [Vector; 2],
        ways: &mut Vec<Way>,
    ) -> Option<Candidates> {
        let pictures = refs.map(|reference| self.task.references[usize::from(reference)]);
        let [Some(first), Some(second)] = pictures else {
            return None;
        };
        let known = self.known(place, shape, refs);
        let area = Area {
            x: 4 * place.0,
            y: 4 * place.1,
            width: shape.width(),
            height: shape.height(),
        };
        let mut halves = Halves {
            planes: [&first.planes[0], &second.planes[0]],
            between: first.between.as_ref().zip(second.between.as_ref()).map(<[_; 2]>::from),
            source: self.task.source(0, area),
            area,
            known: Vec::new(),
            samples: std::mem::take(&mut self.room.halves),
            near: std::mem::take(&mut self.room.near_halves),
        };
        let mut best: Option<Way> = None;
        for mode in self.pair_modes(refs, found, &known) {
            let difference = halves.difference(mode.vectors, &mut self.room.prediction);
            let way = self.way(place, shape, mode, &known, difference);
            if best.is_none_or(|best| way.cost < best.cost) {
                best = Some(way);
            }
            ways.push(way);
        }
        let least = ways.iter().map(|way| way.cost).fold(f32::INFINITY, f32::min);
        let Some(mut best) = best.filter(|best| best.cost < HOPELESS * least) else {
            (self.room.halves, self.room.near_halves) = (halves.samples, halves.near);
            return Some(known);
        };
        for _ in 0..self.task.effort.pair_rounds {
            let before = best.cost;
            for index in 0..2 {
                let centre = best.mode.vectors;
                for (down, across) in SIDES {
                    let mut vectors = centre;
                    vectors[index] = centre[index].plus(down * FINE_STEP, across * FINE_STEP);
                    let mode = self.new_pair(refs, vectors, &known);
                    let difference = halves.difference(vectors, &mut self.room.prediction);
                    let way = self.way(place, shape, mode, &known, difference);
                    if way.cost < best.cost {
                        best = way;
                    }
                }
            }
            if best.cost >= before {
                break;
            }
            ways.push(best);
        }
        (self.room.halves, self.room.near_halves) = (halves.samples, halves.near);
        Some(known)
    }

    /// Two vectors that are coded with their differences to the closest known ones.
    fn new_pair(&self, refs: [u8; 2], vectors: [Vector; 2], known: &Candidates) -> InterMode {
        let distance = |place: &usize| {
            let known = known.list[*place].vectors;
            self.vectors.of(vectors[0].minus(known[0])) + self.vectors.of(vectors[1].minus(known[1]))
        };
        let place = (0..known.count.clamp(1, 3)).min_by_key(distance).unwrap_or(0);
        let nearest = known.list[0].vectors;
        let (sources, place) = match [0, 1].map(|index| vectors[index] == nearest[index]) {
            [true, true] => ([Source::Nearest; 2], 0),
            [true, false] => ([Source::Nearest, Source::New], 0),
            [false, true] => ([Source::New, Source::Nearest], 0),
            [false, false] => ([Source::New; 2], place),
        };
        InterMode {
            refs,
            vectors,
            sources,
            place: place as u8,
            filter: 0,
        }
    }

    fn pair_modes(&self, refs: [u8; 2], found: [Vector; 2], known: &Candidates) -> Vec<InterMode> {
        let nearest = known.list[0].vectors;
        let mut modes = Vec::with_capacity(MOST_PLACES + 3);
        for (place, candidate) in known.list[..known.count.min(MOST_PLACES)].iter().enumerate() {
            let source = if place == 0 { Source::Nearest } else { Source::Near };
            modes.push(InterMode {
                refs,
                vectors: candidate.vectors,
                sources: [source; 2],
                place: place as u8,
                filter: 0,
            });
        }
        for vectors in [found, [nearest[0], found[1]], [found[0], nearest[1]]] {
            if modes.iter().all(|mode| mode.vectors != vectors) {
                modes.push(self.new_pair(refs, vectors, known));
            }
        }
        modes
    }
}
