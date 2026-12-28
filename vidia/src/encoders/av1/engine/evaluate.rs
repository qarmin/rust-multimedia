//! What a block costs when it is predicted in one way or another.

mod from_neighbours;
mod from_two;

use super::{
    block::{Coded, Coder, kind_of_luma},
    candidates::{self, Candidates},
    grid::NO_REFERENCE,
    motion::Vector,
    pixel::Pixel,
    search::{Found, Search},
    shape::Shape,
    symbols::{PRICE_UNIT, Price, flag_price},
    syntax::{Edges, InterMode, Leaf, Mode, Source, Unit, write_mode, write_transforms},
    transform::{Kind, TransformType},
};
use crate::encoders::common::kernels::Block;

/// Price of a bit in the units of a sum of absolute differences, as a share of the quantiser step.
const DIFFERENCE_BIT_SHARE: f32 = 0.05;
/// Intra prediction is not looked at closely where its difference is this many times that of the prediction from other pictures.
const INTRA_LIMIT: f32 = 1.2;
/// A residual with less energy than this, as a share of the square of the step in samples, has no level that would be worth its bits.
const NEGLIGIBLE: f32 = 1.0;
const MOST_PLACES: usize = 4;
const FILTERS: [u8; 2] = [1, 2];

const DCT: TransformType = TransformType::DCT;
const KINDS: [TransformType; 5] = [
    DCT,
    TransformType(Kind::Adst, Kind::Adst),
    TransformType(Kind::Flipped, Kind::Adst),
    TransformType(Kind::Adst, Kind::Flipped),
    TransformType::IDENTITY,
];

/// A way to code a block.
pub struct Choice {
    pub leaf: Leaf,
    pub cost: f32,
}

/// Vectors that were found for a larger block, by reference.
pub type Hints = [Option<Vector>; 8];

/// A way to predict a block with its cost by a simple measure.
#[derive(Clone, Copy)]
struct Way {
    mode: InterMode,
    cost: f32,
}

/// Differences to the prediction of a plane, without gaps, and the sum of their squares.
struct Difference {
    samples: Vec<i16>,
    energy: f32,
}

fn difference<S: Pixel>(a: Block<S>, b: Block<S>, size: (usize, usize)) -> Difference {
    let mut samples = vec![0; size.0 * size.1];
    let energy = S::residual(a, b, size, &mut samples) as f32;
    Difference { samples, energy }
}

impl<S: Pixel> Coder<'_, S> {
    fn weight(&self) -> f32 {
        DIFFERENCE_BIT_SHARE * self.task.steps[1] as f32 * PRICE_UNIT
    }

    fn mode_price(&mut self, leaf: &Leaf, known: Option<&Candidates>) -> u32 {
        let mut price = Price::default();
        write_mode(&mut price, &mut self.cdf, &self.grid, leaf, known, self.task.rules);
        price.total
    }

    fn transforms_price(&mut self, leaf: &Leaf) -> u32 {
        let mut price = Price::default();
        write_transforms(&mut price, &mut self.cdf, &self.grid, leaf);
        price.total
    }

    fn skip_price(&self, leaf: &Leaf, is_skipped: bool) -> u32 {
        let context = self.grid.neighbours(leaf.x, leaf.y).skipped();
        flag_price(self.cdf.m.skip[context], is_skipped)
    }

    pub fn known(&self, place: (usize, usize), shape: Shape, refs: [u8; 2]) -> Candidates {
        candidates::find(&self.grid, place, shape, refs, self.task.later)
    }

    /// Codes parts of the residual of a plane one after the other. Returns their cost against leaving the residual out.
    fn code_parts(
        &mut self,
        leaf: &mut Leaf,
        plane: usize,
        shape: Shape,
        residual: &Difference,
        kinds: &[TransformType],
    ) -> f32 {
        let whole = if plane > 0 { leaf.shape.chroma() } else { leaf.shape };
        let mut edges = Edges::new(&self.grid, leaf.x, leaf.y, whole, plane);
        let mut cost = 0.0;
        let is_negligible = residual.energy < NEGLIGIBLE * self.task.sample_energy();
        for place in whole.tiles(shape) {
            let block = leaf.coefficients(plane, shape, edges.contexts(place, shape, shape == whole));
            if is_negligible {
                edges.remember(place, shape, super::coef::remembered(&[]));
                leaf.units.push(Unit { kind: DCT, count: 0 });
                cost += self.task.cost(self.empty_price(block, true));
                continue;
            }
            let samples = &residual.samples[4 * (place.1 * whole.width() + place.0)..];
            let start = leaf.levels.len();
            let coded = self.code(block, (samples, whole.width()), kinds, &mut leaf.levels);
            edges.remember(place, shape, super::coef::remembered(&leaf.levels[start..]));
            leaf.units.push(Unit {
                kind: coded.kind,
                count: coded.count,
            });
            cost += self.price_less_gain(&coded);
        }
        cost
    }

    fn price_less_gain(&self, coded: &Coded) -> f32 {
        self.task.cost(coded.price) - coded.gain
    }

    /// The cost of a block that is predicted from other pictures.
    fn inter_choice(&mut self, place: (usize, usize), shape: Shape, mode: InterMode, known: &Candidates) -> Choice {
        let mut leaf = Leaf {
            x: place.0,
            y: place.1,
            shape,
            mode: Mode::Inter(mode),
            palette: None,
            is_divided: false,
            units: Vec::with_capacity(6),
            levels: Vec::new(),
        };
        let differences: [Difference; 3] = std::array::from_fn(|plane| {
            let prediction = &mut self.room.prediction;
            self.task.predict(plane, &leaf, prediction);
            let area = leaf.area(plane);
            difference(self.task.source(plane, area), prediction.block(), area.size())
        });
        let energy: f32 = differences.iter().map(|difference| difference.energy).sum();
        let modes = self.mode_price(&leaf, Some(known));
        let skipped = Choice {
            cost: energy + self.task.cost(modes + self.skip_price(&leaf, true)),
            leaf: leaf.clone(),
        };
        let coded_price = modes + self.skip_price(&leaf, false);
        let kinds = &KINDS[..self.task.effort.inter_kinds];
        let mut luma_cost = self.code_parts(&mut leaf, 0, shape, &differences[0], kinds);
        if leaf.units[0].count > 0 && self.task.effort.has_divided {
            let whole_price = self.transforms_price(&leaf);
            let mut divided = Leaf {
                is_divided: true,
                units: Vec::with_capacity(6),
                levels: Vec::with_capacity(leaf.levels.len()),
                ..leaf.clone()
            };
            let part = divided.transform();
            let cost = self.code_parts(&mut divided, 0, part, &differences[0], &KINDS);
            let divided_price = self.transforms_price(&divided);
            if cost + self.task.cost(divided_price) < luma_cost + self.task.cost(whole_price) {
                leaf = divided;
                luma_cost = cost;
            }
        }
        let small = shape.chroma();
        let kind = leaf.units.first().map_or(DCT, |unit| kind_of_luma(unit.kind, small));
        let mut cost = energy + luma_cost + self.task.cost(coded_price + self.transforms_price(&leaf));
        for plane in 1..3 {
            cost += self.code_parts(&mut leaf, plane, small, &differences[plane], &[kind]);
            // the type of the luma holds even where only chroma is coded
            if let Some(unit) = leaf.units.last_mut() {
                unit.kind = kind;
            }
        }
        if cost < skipped.cost && leaf.units.iter().any(|unit| unit.count > 0) {
            Choice { leaf, cost }
        } else {
            skipped
        }
    }

    /// The cost of a way to predict by a simple measure.
    fn way(
        &mut self,
        place: (usize, usize),
        shape: Shape,
        mode: InterMode,
        known: &Candidates,
        difference: f32,
    ) -> Way {
        let leaf = Leaf {
            x: place.0,
            y: place.1,
            shape,
            mode: Mode::Inter(mode),
            palette: None,
            is_divided: false,
            units: Vec::new(),
            levels: Vec::new(),
        };
        Way {
            mode,
            cost: difference + self.weight() * self.mode_price(&leaf, Some(known)) as f32,
        }
    }

    fn luma_difference(&mut self, place: (usize, usize), shape: Shape, mode: InterMode) -> f32 {
        let leaf = Leaf {
            x: place.0,
            y: place.1,
            shape,
            mode: Mode::Inter(mode),
            palette: None,
            is_divided: false,
            units: Vec::new(),
            levels: Vec::new(),
        };
        let area = leaf.area(0);
        if mode.refs[1] == NO_REFERENCE
            && mode.filter == 0
            && let Some(reference) = self.task.references[usize::from(mode.refs[0])]
            && let Some(between) = &reference.between
        {
            return between.difference(&reference.planes[0], self.task.source(0, area), area, mode.vectors[0]) as f32;
        }
        let prediction = &mut self.room.prediction;
        self.task.predict(0, &leaf, prediction);
        S::satd(self.task.source(0, area), prediction.block(), area.size()) as f32
    }

    /// The ways to predict a block from one picture.
    fn single_ways(
        &mut self,
        place: (usize, usize),
        shape: Shape,
        reference: u8,
        hints: &mut Hints,
        ways: &mut Vec<Way>,
    ) -> Option<Candidates> {
        let picture = self.task.references[usize::from(reference)]?;
        let refs = [reference, NO_REFERENCE];
        let known = self.known(place, shape, refs);
        let area = super::motion::Area {
            x: 4 * place.0,
            y: 4 * place.1,
            width: shape.width(),
            height: shape.height(),
        };
        let hint = hints[usize::from(reference)];
        let search = Search {
            reference: picture,
            source: self.task.source(0, area),
            area,
            prices: &self.vectors,
            weight: self.weight(),
            known: known.list[0].vectors[0],
            effort: &self.task.effort,
        };
        let starts = known.list[..known.count.min(MOST_PLACES)]
            .iter()
            .map(|known| known.vectors[0]);
        let Found {
            vector: found,
            difference: of_found,
        } = search.run(starts, hint, &mut self.room.prediction);
        hints[usize::from(reference)] = Some(found);
        let mode = |vector: Vector, source: Source, place: usize| InterMode {
            refs,
            vectors: [vector, Vector::default()],
            sources: [source, Source::Nearest],
            place: place as u8,
            filter: 0,
        };
        let mut modes = Vec::with_capacity(MOST_PLACES + 2);
        for (index, known) in known.list[..known.count.min(MOST_PLACES)].iter().enumerate() {
            let source = if index == 0 { Source::Nearest } else { Source::Near };
            modes.push(mode(known.vectors[0], source, index));
        }
        modes.push(mode(Vector::default(), Source::Still, 0));
        if modes.iter().all(|mode| mode.vectors[0] != found) {
            let nearest = |place: &usize| self.vectors.of(found.minus(known.list[*place].vectors[0]));
            let place = (0..known.count.clamp(1, 3)).min_by_key(nearest).unwrap_or(0);
            modes.push(mode(found, Source::New, place));
        }
        // several ways often have the same vector
        let mut differences = Vec::with_capacity(modes.len() + 1);
        differences.push((found, of_found));
        for mode in modes {
            let vector = mode.vectors[0];
            let seen = differences.iter().find(|seen| seen.0 == vector).map(|seen| seen.1);
            let difference = seen.unwrap_or_else(|| {
                let difference = self.luma_difference(place, shape, mode);
                differences.push((vector, difference));
                difference
            });
            let way = self.way(place, shape, mode, &known, difference);
            ways.push(way);
        }
        Some(known)
    }

    /// The best prediction from other pictures and its cost by the simple measure.
    fn best_inter(&mut self, place: (usize, usize), shape: Shape, hints: &mut Hints) -> Option<(Choice, f32)> {
        let mut ways = Vec::new();
        let mut known = Vec::new();
        for reference in 1..8 {
            if let Some(candidates) = self.single_ways(place, shape, reference, hints, &mut ways) {
                known.push(([reference, NO_REFERENCE], candidates));
            }
        }
        for refs in self.task.pairs.clone() {
            if let [Some(a), Some(b)] = refs.map(|reference| hints[usize::from(reference)])
                && let Some(candidates) = self.compound_ways(place, shape, refs, [a, b], &mut ways)
            {
                known.push((refs, candidates));
            }
        }
        ways.sort_by(|a, b| a.cost.total_cmp(&b.cost));
        let most = self.task.effort.inter_candidates;
        let mut kept: Vec<Way> = Vec::with_capacity(most);
        for way in ways {
            let is_same = |other: &Way| other.mode.refs == way.mode.refs && other.mode.vectors == way.mode.vectors;
            if kept.len() < most && !kept.iter().any(is_same) {
                kept.push(way);
            }
        }
        let candidates = |refs: [u8; 2]| known.iter().find(|known| known.0 == refs).map(|known| &known.1);
        let least = kept.first()?.cost;
        let mut best: Option<Choice> = None;
        for mut way in kept {
            let known = candidates(way.mode.refs)?;
            let has_fraction = way.mode.vectors.iter().any(|vector| (vector.x | vector.y) & 7 != 0);
            if has_fraction && self.task.effort.has_filters {
                for filter in FILTERS {
                    let mode = InterMode { filter, ..way.mode };
                    let difference = self.luma_difference(place, shape, mode);
                    let other = self.way(place, shape, mode, known, difference);
                    if other.cost < way.cost {
                        way = other;
                    }
                }
            }
            let choice = self.inter_choice(place, shape, way.mode, known);
            if best.as_ref().is_none_or(|best| choice.cost < best.cost) {
                best = Some(choice);
            }
        }
        Some((best?, least))
    }

    /// The best way to code a block. Its reconstruction is left undefined.
    pub fn choose(&mut self, place: (usize, usize), shape: Shape, hints: &mut Hints) -> Option<Choice> {
        if self.task.rules.is_key {
            return self.best_intra(place, shape, f32::INFINITY);
        }
        let (inter, difference) = self.best_inter(place, shape, hints)?;
        if inter.leaf.is_skipped() {
            return Some(inter);
        }
        if difference < self.flat_difference(place, shape) * self.task.effort.sure_share {
            return Some(inter);
        }
        let intra = self.best_intra(place, shape, INTRA_LIMIT * difference);
        Some(intra.filter(|intra| intra.cost < inter.cost).unwrap_or(inter))
    }
}
