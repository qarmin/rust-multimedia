//! What a block costs when it is predicted from the samples around it.

use std::sync::Arc;

use super::{Choice, DCT, difference};
use crate::encoders::av1::engine::{
    block::{Coder, kind_of_mode},
    coef::remembered,
    effort::ALL_MODES,
    intra::{self, FROM_LUMA, is_directional},
    motion::SIDE,
    palette::Palette,
    pixel::Pixel,
    shape::Shape,
    symbols::PRICE_UNIT,
    syntax::{Edges, IntraMode, Leaf, MOST_FROM_LUMA, Mode, Part, Unit},
    transform::{Kind, TransformType},
};

const KINDS: [TransformType; 5] = [
    DCT,
    TransformType(Kind::Adst, Kind::Adst),
    TransformType(Kind::Adst, Kind::Dct),
    TransformType(Kind::Dct, Kind::Adst),
    TransformType::IDENTITY,
];

impl<S: Pixel> Coder<'_, S> {
    /// The difference of the luma to its prediction by the mean of the samples around it.
    pub(super) fn flat_difference(&self, place: (usize, usize), shape: Shape) -> f32 {
        let edges = self.edges(place, shape, 0, (0, 0), shape);
        let mut prediction = [S::default(); SIDE * SIDE];
        edges.predict(shape, intra::DC, 0, (&mut prediction, SIDE));
        let source = self.task.source[0].samples(4 * place.0, 4 * place.1);
        S::satd_of_any(source, (&prediction, SIDE), (shape.width(), shape.height())) as f32
    }

    /// The luma modes with the smallest differences to the source first.
    fn ranked_luma(&self, place: (usize, usize), shape: Shape) -> Vec<(f32, u8, i8)> {
        let edges = self.edges(place, shape, 0, (0, 0), shape);
        let (source, size) = (
            self.task.source[0].samples(4 * place.0, 4 * place.1),
            (shape.width(), shape.height()),
        );
        let turn_price = self.weight() * 2.0 / PRICE_UNIT;
        let mut prediction = [S::default(); SIDE * SIDE];
        let mut of = |mode: u8, turn: i8| {
            edges.predict(shape, mode, turn, (&mut prediction, SIDE));
            let price = if turn == 0 { 0.0 } else { turn_price };
            (
                price + S::satd_of_any(source, (&prediction, SIDE), size) as f32,
                mode,
                turn,
            )
        };
        let modes = if self.task.rules.is_key {
            &ALL_MODES
        } else {
            self.task.effort.intra_modes
        };
        let mut ranked: Vec<_> = modes.iter().map(|&mode| of(mode, 0)).collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        let direction = ranked
            .iter()
            .find(|ranked| is_directional(ranked.1))
            .map_or(0, |ranked| ranked.1);
        if direction > 0 && self.task.effort.has_turns {
            let turns = [-2, 2].map(|turn| of(direction, turn));
            let near = if turns[0].0 < turns[1].0 { [-3, -1] } else { [3, 1] };
            ranked.extend(turns.into_iter().chain(near.map(|turn| of(direction, turn))));
            ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        ranked
    }

    /// Codes the luma of an intra block part by part into the reconstruction. Returns the cost.
    fn intra_luma(&mut self, leaf: &mut Leaf, mode: IntraMode) -> f32 {
        let transform = leaf.transform();
        let mut edges = Edges::new(&self.grid, leaf.x, leaf.y, leaf.shape, 0);
        let mut cost = 0.0;
        for unit in leaf.shape.tiles(transform) {
            self.predict_intra(leaf, mode, 0, unit, transform);
            let contexts = edges.contexts(unit, transform, !leaf.is_divided);
            let start = leaf.levels.len();
            cost += self.intra_part(leaf, (0, unit, transform), contexts, &KINDS);
            edges.remember(unit, transform, remembered(&leaf.levels[start..]));
        }
        cost
    }

    /// Codes what the prediction in the reconstruction misses, and adds it.
    fn intra_part(
        &mut self,
        leaf: &mut Leaf,
        (plane, unit, shape): (usize, (usize, usize), Shape),
        contexts: (u8, u8),
        kinds: &[TransformType],
    ) -> f32 {
        let shift = usize::from(plane > 0);
        let (x, y) = (4 * ((leaf.x >> shift) + unit.0), 4 * ((leaf.y >> shift) + unit.1));
        let size = (shape.width(), shape.height());
        let missing = difference(
            self.task.source[plane].samples(x, y),
            self.recon[plane].samples(x, y),
            size,
        );
        let block = leaf.coefficients(plane, shape, contexts);
        let start = leaf.levels.len();
        let coded = self.code(block, (&missing.samples, size.0), kinds, &mut leaf.levels);
        let part = Part {
            plane,
            place: unit,
            shape,
            kind: coded.kind,
            levels: &leaf.levels[start..],
        };
        self.add((leaf.x, leaf.y), &part);
        leaf.units.push(Unit {
            kind: coded.kind,
            count: coded.count,
        });
        missing.energy + self.price_less_gain(&coded)
    }

    /// How well luma foretells chroma, in eighths.
    fn alphas(&self, place: (usize, usize), shape: Shape) -> [i8; 2] {
        let luma = intra::luma_shape(&self.recon[0], (4 * place.0, 4 * place.1), shape);
        [1, 2].map(|plane| {
            let mean = (self
                .edges(
                    place,
                    Shape::new(shape.across + 1, shape.down + 1),
                    plane,
                    (0, 0),
                    shape,
                )
                .mean(shape))
            .get();
            let (source, stride) = self.task.source[plane].samples(2 * place.0, 2 * place.1);
            let (mut product, mut energy) = (0.0, 0.0);
            for (row, luma) in source
                .chunks(stride)
                .zip(luma.chunks_exact(shape.width()))
                .take(shape.height())
            {
                for (&sample, &luma) in row.iter().zip(luma) {
                    let luma = f32::from(luma);
                    product += (sample.get() - mean) as f32 * luma;
                    energy += luma * luma;
                }
            }
            let alpha = if energy > 0.0 { product * 64.0 / energy } else { 0.0 };
            alpha.round().clamp(-16.0, 16.0) as i8
        })
    }

    /// Codes the chroma of an intra block with some mode. Returns the cost without the mode.
    fn intra_chroma(&mut self, leaf: &mut Leaf, mode: IntraMode) -> f32 {
        let small = leaf.shape.chroma();
        let kind = kind_of_mode(mode.chroma, small);
        let mut cost = 0.0;
        for plane in 1..3 {
            self.predict_intra(leaf, mode, plane, (0, 0), small);
            let contexts = Edges::new(&self.grid, leaf.x, leaf.y, small, plane).contexts((0, 0), small, true);
            cost += self.intra_part(leaf, (plane, (0, 0), small), contexts, &[kind]);
            if let Some(unit) = leaf.units.last_mut() {
                unit.kind = kind;
            }
        }
        cost
    }

    /// The chroma mode of those with an own direction whose prediction is the nearest to the source.
    fn best_chroma(&self, place: (usize, usize), shape: Shape, luma: IntraMode) -> (u8, i8) {
        let small = shape.chroma();
        let edges = [1, 2].map(|plane| self.edges(place, shape, plane, (0, 0), small));
        let mut modes = vec![
            (intra::DC, 0),
            (intra::VERTICAL, 0),
            (intra::HORIZONTAL, 0),
            (intra::SMOOTH, 0),
            (intra::PAETH, 0),
        ];
        if !modes.contains(&(luma.mode, luma.turn)) {
            modes.push((luma.mode, luma.turn));
        }
        let mut prediction = [S::default(); SIDE * SIDE];
        let mut difference = |&(mode, turn): &(u8, i8)| {
            let mut sum = if mode == luma.mode {
                0.0
            } else {
                self.weight() / PRICE_UNIT
            };
            for (index, edges) in edges.iter().enumerate() {
                edges.predict(small, mode, turn, (&mut prediction, SIDE));
                let source = self.task.source[index + 1].samples(2 * place.0, 2 * place.1);
                sum += S::satd_of_any(source, (&prediction, SIDE), (small.width(), small.height())) as f32;
            }
            sum
        };
        let best = modes
            .iter()
            .map(|mode| (difference(mode), *mode))
            .min_by(|a, b| a.0.total_cmp(&b.0));
        best.map_or((intra::DC, 0), |best| best.1)
    }

    /// The best intra prediction, unless its difference to the source is above `most`. The reconstruction of the block is left undefined.
    pub fn best_intra(&mut self, place: (usize, usize), shape: Shape, most: f32) -> Option<Choice> {
        let palettes = if self.task.rules.has_palettes {
            Palette::of(self.task.source[0].samples(4 * place.0, 4 * place.1), shape)
        } else {
            Vec::new()
        };
        let mut ranked = self.ranked_luma(place, shape);
        ranked.truncate(self.task.effort.intra_candidates);
        if ranked.first()?.0 > most {
            ranked.clear();
        }
        let modes = ranked.into_iter().map(|(_, mode, turn)| (mode, turn, None));
        let with_palettes = palettes
            .into_iter()
            .map(|palette| (intra::DC, 0, Some(Arc::new(palette))));
        let empty = |mode: IntraMode, palette: Option<Arc<Palette>>, is_divided: bool| Leaf {
            x: place.0,
            y: place.1,
            shape,
            mode: Mode::Intra(mode),
            palette,
            is_divided,
            units: Vec::with_capacity(6),
            levels: Vec::new(),
        };
        let mut best: Option<(f32, Leaf, IntraMode)> = None;
        for (mode, turn, palette) in modes.chain(with_palettes) {
            let mode = IntraMode {
                mode,
                turn,
                ..IntraMode::default()
            };
            let mut leaf = empty(mode, palette, false);
            let price = self.mode_price(&leaf, None) + self.transforms_price(&leaf);
            let cost = self.task.cost(price) + self.intra_luma(&mut leaf, mode);
            if best.as_ref().is_none_or(|best| cost < best.0) {
                best = Some((cost, leaf, mode));
            }
        }
        let (mut cost, mut leaf, mode) = best?;
        if leaf.units[0].count > 0 && self.task.effort.has_divided {
            let mut divided = empty(mode, leaf.palette.clone(), true);
            let price = self.mode_price(&divided, None) + self.transforms_price(&divided);
            let divided_cost = self.task.cost(price) + self.intra_luma(&mut divided, mode);
            if divided_cost < cost {
                (cost, leaf) = (divided_cost, divided);
            }
        }
        // chroma may be predicted from the luma as it was chosen
        for part in leaf.parts() {
            self.predict_intra(&leaf, mode, 0, part.place, part.shape);
            self.add(place, &part);
        }
        let without = self.mode_price(&leaf, None);
        let (units, levels) = (leaf.units.len(), leaf.levels.len());
        let (chroma, chroma_turn) = self.best_chroma(place, shape, mode);
        let mut modes = vec![IntraMode {
            chroma,
            chroma_turn,
            ..mode
        }];
        if shape.larger() <= MOST_FROM_LUMA {
            let alphas = self.alphas(place, shape.chroma());
            if alphas != [0, 0] {
                modes.push(IntraMode {
                    chroma: FROM_LUMA,
                    alphas,
                    ..mode
                });
            }
        }
        let mut best: Option<Choice> = None;
        for mode in modes {
            let mut leaf = Leaf {
                mode: Mode::Intra(mode),
                ..leaf.clone()
            };
            leaf.units.truncate(units);
            leaf.levels.truncate(levels);
            let price = self.mode_price(&leaf, None);
            let chroma = self.intra_chroma(&mut leaf, mode);
            let mut cost = cost + chroma + self.task.cost(price) - self.task.cost(without);
            let is_empty = leaf.units.iter().all(|unit| unit.count == 0);
            if is_empty {
                leaf.units.clear();
            }
            cost += self.task.cost(self.skip_price(&leaf, is_empty));
            if best.as_ref().is_none_or(|best| cost < best.cost) {
                best = Some(Choice { leaf, cost });
            }
        }
        best
    }
}
