//! What a block costs when it is predicted from other frames.

use super::{
    BLOCK, Choice, FrameCoder, Motion, PLANES, Place, Prediction,
    evaluate::{samples_at, transforms},
};
use crate::encoders::vp9::{
    inter::{self, Surroundings},
    motion::{self, has_eighths},
    pixel::Pixel,
    search::Search,
    symbols::{PRICE_UNIT, Price},
    types::{BlockSize, Interpolation, Mode, RefKind, Refs, TransformSize, Vector},
};

/// Price of a bit in the units of a sum of absolute differences, as a share of the quantiser step.
const DIFFERENCE_BIT_SHARE: f32 = 0.05;
/// The vectors of a pair are moved by a quarter of a sample, in eighths.
const FINE_STEP: i16 = 2;
const SIDES: [(i16, i16); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];
/// Pairs this many times as expensive as the best prediction from one frame are not made better.
const HOPELESS: f32 = 1.1;

type Samples<S> = [S; BLOCK * BLOCK];

/// The vectors that were found for a larger block, by reference.
pub(super) type Hints = [Option<Vector>; 3];

/// A way to predict a block with its cost by a simple measure.
type Way = (f32, Motion);

/// The rounded average of two predictions is left in the first one.
fn average<S: Pixel>(first: &mut Samples<S>, second: &Samples<S>, (width, height): (usize, usize)) {
    let rows = first.as_chunks_mut::<BLOCK>().0.iter_mut().zip(second.as_chunks().0);
    for (to, from) in rows.take(height) {
        let from: &[S; BLOCK] = from;
        for (to, &from) in to[..width].iter_mut().zip(from) {
            *to = to.mean(from);
        }
    }
}

/// Predictions of luma from single frames, kept for other pairs.
struct Halves<'a, 'b, S> {
    coder: &'a FrameCoder<'b, S>,
    around: &'a Surroundings,
    refs: Refs,
    known: Vec<(usize, Vector, Box<Samples<S>>)>,
}

impl<S: Pixel> Halves<'_, '_, S> {
    fn of(&mut self, index: usize, vector: Vector) -> usize {
        if let Some(known) = self.known.iter().position(|half| (half.0, half.1) == (index, vector)) {
            return known;
        }
        let mut out = Box::new([S::default(); BLOCK * BLOCK]);
        let motion = Motion::single(self.refs[index], vector);
        self.coder.predict_plane(0, self.around, &motion, 0, &mut out);
        self.known.push((index, vector, out));
        self.known.len() - 1
    }

    fn difference(&mut self, vectors: [Vector; 2]) -> f32 {
        let [a, b] = [0, 1].map(|index| self.of(index, vectors[index]));
        let mut both = self.known[a].2.clone();
        average(
            &mut both,
            &self.known[b].2,
            (self.around.size.width(), self.around.size.height()),
        );
        self.coder.difference_to(self.around, &both)
    }
}

impl Motion {
    fn single(kind: Option<RefKind>, vector: Vector) -> Self {
        Self {
            refs: [kind, None],
            vectors: [vector, Vector::default()],
            mode: Mode::New,
            interpolation: Interpolation::Regular,
            best: Default::default(),
        }
    }
}

impl<S: Pixel> FrameCoder<'_, S> {
    /// A plane of the prediction from one of the references.
    fn predict_plane(&self, plane: usize, around: &Surroundings, motion: &Motion, index: usize, out: &mut Samples<S>) {
        let reference = motion.refs[index].and_then(|kind| self.references[kind as usize]);
        let Some(reference) = reference else { return };
        let at = self.geometry(plane, (around.column, around.row), around.size);
        inter::predict(
            &reference.planes[plane],
            (4 * at.x, 4 * at.y),
            (4 * at.width, 4 * at.height),
            around.clamp(motion.vectors[index], usize::from(plane > 0)),
            motion.interpolation,
            (out, BLOCK),
        );
    }

    fn difference_to(&self, around: &Surroundings, prediction: &Samples<S>) -> f32 {
        let source = samples_at(&self.source.planes[0], 2 * around.column, 2 * around.row);
        let size = (around.size.width(), around.size.height());
        S::satd(source, (prediction, BLOCK), size) as f32
    }

    /// Predicts a plane from one frame or from two.
    fn predict_motion(&self, plane: usize, around: &Surroundings, motion: &Motion, out: &mut Samples<S>) {
        self.predict_plane(plane, around, motion, 0, out);
        if motion.count() > 1 {
            let mut second = [S::default(); BLOCK * BLOCK];
            self.predict_plane(plane, around, motion, 1, &mut second);
            let shift = usize::from(plane > 0);
            average(
                out,
                &second,
                (around.size.width() >> shift, around.size.height() >> shift),
            );
        }
    }

    /// Predicts all planes and takes the differences to the source. Returns the sum of their squares.
    pub(super) fn predict_inter(&mut self, place: Place, size: BlockSize, motion: Motion) -> f32 {
        let around = self.around(place, size);
        let mut energy = 0_u64;
        let mut predictions = std::mem::take(&mut self.predictions);
        for (plane, prediction) in predictions.iter_mut().enumerate() {
            self.predict_motion(plane, &around, &motion, prediction);
            let at = self.geometry(plane, place, size);
            let source = samples_at(&self.source.planes[plane], at.x, at.y);
            let sides = (4 * at.width, 4 * at.height);
            energy += u64::from(S::residual(
                source,
                (prediction, BLOCK),
                sides,
                &mut self.residuals[plane],
            ));
        }
        self.predictions = predictions;
        energy as f32
    }

    fn inter_choice(&mut self, place: Place, size: BlockSize, motion: Motion) -> Choice {
        let prediction = Prediction::Inter(motion);
        let energy = self.predict_inter(place, size, motion);
        let modes = self.price(|sink| self.write_modes(sink, place, size, prediction));
        let mut best = Choice {
            prediction,
            transform: size.max_transform(),
            skip: true,
            cost: energy + modes + self.skip_price(place, true),
        };
        let coded_price = modes + self.skip_price(place, false);
        let mut chroma: Option<(TransformSize, f32)> = None;
        let mut before = f32::INFINITY;
        for transform in transforms(size, self.effort.smaller_transforms) {
            let mut cost = coded_price + self.price(|sink| self.write_transform(sink, place, size, transform));
            cost += self.inter_plane(place, size, 0, transform, false, |_, _, _| {});
            let wanted = size.chroma_transform(transform);
            cost += match chroma {
                Some((known, cost)) if known == wanted => cost,
                _ => {
                    let cost = (1..PLANES)
                        .map(|plane| self.inter_plane(place, size, plane, wanted, false, |_, _, _| {}))
                        .sum();
                    chroma = Some((wanted, cost));
                    cost
                }
            };
            if cost < best.cost {
                best = Choice {
                    transform,
                    skip: false,
                    cost,
                    ..best
                };
            }
            if cost > before {
                break;
            }
            before = cost;
        }
        best
    }

    /// Price of the way to predict in the units of a difference.
    fn motion_price(&self, place: Place, size: BlockSize, motion: Motion) -> f32 {
        let mut price = Price::new(self.probabilities);
        self.write_modes(&mut price, place, size, Prediction::Inter(motion));
        self.price_weight() * price.total as f32
    }

    fn price_weight(&self) -> f32 {
        DIFFERENCE_BIT_SHARE * self.transforms.step() * PRICE_UNIT as f32
    }

    /// The cost by the simple measure.
    fn way(&self, around: &Surroundings, motion: Motion) -> Way {
        let price = self.motion_price((around.column, around.row), around.size, motion);
        let mut prediction = [S::default(); BLOCK * BLOCK];
        self.predict_motion(0, around, &motion, &mut prediction);
        (price + self.difference_to(around, &prediction), motion)
    }

    /// The ways to predict a block from one frame.
    fn single_ways(
        &self,
        around: &Surroundings,
        kind: RefKind,
        predicted: [Vector; 2],
        hints: &mut Hints,
        ways: &mut Vec<Way>,
    ) {
        let Some(reference) = self.references[kind as usize] else {
            return;
        };
        let hint = &mut hints[kind as usize];
        let search = Search {
            reference: &reference.planes[0],
            source: &self.source.planes[0],
            around,
            prices: &self.vector_prices,
            price_weight: self.price_weight(),
            best: predicted[0],
        };
        let starts = [predicted[0], predicted[1], hint.unwrap_or_default()];
        let found = search.run(&starts, hint.is_some());
        *hint = Some(found);
        let modes = [
            (Mode::Zero, Vector::default()),
            (Mode::Nearest, predicted[0]),
            (Mode::Near, predicted[1]),
            (Mode::New, found),
        ];
        ways.extend(modes.map(|(mode, vector)| {
            let motion = Motion {
                mode,
                best: [predicted[0], Vector::default()],
                ..Motion::single(Some(kind), vector)
            };
            self.way(around, motion)
        }));
    }

    /// The ways to predict a block from the average of two frames, in which `found` were the best vectors for each alone.
    fn pair_ways(
        &self,
        around: &Surroundings,
        refs: [RefKind; 2],
        (nearest, near): ([Vector; 2], [Vector; 2]),
        found: [Vector; 2],
        ways: &mut Vec<Way>,
    ) {
        let place = (around.column, around.row);
        let motion = |mode: Mode, vectors: [Vector; 2]| Motion {
            refs: refs.map(Some),
            vectors,
            mode,
            interpolation: Interpolation::Regular,
            best: nearest,
        };
        let mut halves = Halves {
            coder: self,
            around,
            refs: refs.map(Some),
            known: Vec::new(),
        };
        let mut best: Option<Way> = None;
        let modes = [
            (Mode::Zero, Default::default()),
            (Mode::Nearest, nearest),
            (Mode::Near, near),
            (Mode::New, found),
        ];
        for (mode, vectors) in modes {
            let motion = motion(mode, vectors);
            let cost = self.motion_price(place, around.size, motion) + halves.difference(vectors);
            ways.push((cost, motion));
            if best.is_none_or(|best| cost < best.0) {
                best = Some((cost, motion));
            }
        }
        let least = ways.iter().map(|way| way.0).fold(f32::INFINITY, f32::min);
        let Some(mut best) = best.filter(|best| best.0 < HOPELESS * least) else {
            return;
        };
        // eighths can only be coded next to a prediction that allows them
        let is_possible =
            |(vector, nearest): (Vector, Vector)| has_eighths(nearest) || (vector.row | vector.column) & 1 == 0;
        if !best.1.vectors.into_iter().zip(nearest).all(is_possible) {
            return;
        }
        for _ in 0..self.effort.pair_rounds {
            let before = best.0;
            for index in 0..2 {
                let centre = best.1.vectors;
                for (row, column) in SIDES {
                    let mut vectors = centre;
                    vectors[index].row += row * FINE_STEP;
                    vectors[index].column += column * FINE_STEP;
                    let motion = motion(Mode::New, vectors);
                    let cost = self.motion_price(place, around.size, motion) + halves.difference(vectors);
                    if cost < best.0 {
                        best = (cost, motion);
                    }
                }
            }
            if best.0 >= before {
                break;
            }
            ways.push(best);
        }
    }

    /// The best prediction from other frames and its difference to the source.
    pub(super) fn best_inter(&mut self, place: Place, size: BlockSize, hints: &mut Hints) -> Option<(Choice, f32)> {
        let around = self.around(place, size);
        let mut ways = Vec::new();
        let predicted = RefKind::ALL.map(|kind| {
            let reference = self.references[kind as usize];
            reference.map_or_else(Default::default, |_| motion::predictions(self, &around, kind))
        });
        for (kind, predicted) in RefKind::ALL.into_iter().zip(predicted) {
            self.single_ways(&around, kind, predicted, hints, &mut ways);
        }
        for first in [RefKind::Last, RefKind::Golden] {
            let kinds = [first, RefKind::Later];
            if let [Some(a), Some(b)] = kinds.map(|kind| hints[kind as usize]) {
                let [first, second] = kinds.map(|kind| predicted[kind as usize]);
                let known = ([first[0], second[0]], [first[1], second[1]]);
                self.pair_ways(&around, kinds, known, [a, b], &mut ways);
            }
        }
        let by_cost = |a: &Way, b: &Way| a.0.total_cmp(&b.0);
        ways.sort_by(by_cost);
        let mut kept: Vec<Way> = Vec::with_capacity(self.effort.inter_candidates);
        for way in ways {
            let is_same = |kept: &Way| kept.1.refs == way.1.refs && kept.1.vectors == way.1.vectors;
            if kept.len() < self.effort.inter_candidates && !kept.iter().any(is_same) {
                kept.push(way);
            }
        }
        for way in &mut kept {
            // whole vectors look the same with all filters
            if self.effort.has_filters && way.1.has_fractions() {
                let filters = [Interpolation::Smooth, Interpolation::Sharp]
                    .map(|interpolation| self.way(&around, Motion { interpolation, ..way.1 }));
                if let Some(better) = filters.into_iter().min_by(by_cost).filter(|better| better.0 < way.0) {
                    *way = better;
                }
            }
        }
        let least = kept.iter().map(|way| way.0).fold(f32::INFINITY, f32::min);
        let choices = kept
            .into_iter()
            .map(|(_, motion)| self.inter_choice(place, size, motion));
        let best = choices.min_by(|a, b| a.cost.total_cmp(&b.cost))?;
        Some((best, least))
    }
}
