//! What a block costs when it is predicted in one way or another.

use super::{
    Choice, Edges, FrameCoder, PLANES, Place, Prediction,
    from_others::Hints,
    transform_coder::{Coded, Residual},
};
use crate::encoders::vp9::{
    coef::Kind,
    intra::{self, Area, Edge},
    picture::Plane,
    pixel::Pixel,
    probabilities::SKIP,
    symbols::{PRICE_UNIT, Price, bit_price},
    transform::Output,
    types::{BlockSize, Mode, TransformSize, TransformType},
};

/// How many modes of chroma are looked at closely, of those that a simple measure puts first.
const CHROMA_CANDIDATES: usize = 2;
/// Intra prediction is not looked at closely where its difference is this many times that of the prediction from other frames.
const INTRA_LIMIT: f32 = 1.2;
/// Samples of a side of the largest transform.
const TRANSFORM: usize = 32;

fn energy_of((samples, stride): Residual<'_>, side: usize) -> f32 {
    samples
        .chunks(stride)
        .take(side)
        .flat_map(|row| &row[..side])
        .map(|&value| (i32::from(value) * i32::from(value)) as u32)
        .sum::<u32>() as f32
}

pub(super) fn copy_block<S: Copy>(
    from: (&[S], usize),
    (width, height): (usize, usize),
    (to, stride): (&mut [S], usize),
) {
    for (to, from) in to.chunks_mut(stride).zip(from.0.chunks(from.1)).take(height) {
        to[..width].copy_from_slice(&from[..width]);
    }
}

/// The samples of a plane from the 4x4 unit at (`x`, `y`) on.
pub(super) fn samples_at<S>(plane: &Plane<S>, x: usize, y: usize) -> (&[S], usize) {
    (&plane.samples[4 * (y * plane.stride + x)..], plane.stride)
}

pub(super) fn samples_at_mut<S>(plane: &mut Plane<S>, x: usize, y: usize) -> (&mut [S], usize) {
    (&mut plane.samples[4 * (y * plane.stride + x)..], plane.stride)
}

/// The largest transform of a block and up to `smaller` sizes below it.
pub(super) fn transforms(size: BlockSize, smaller: usize) -> impl Iterator<Item = TransformSize> {
    let largest = size.max_transform() as usize;
    (0..=smaller).filter_map(move |step| TransformSize::ALL.get(largest.checked_sub(step)?).copied())
}

const fn is_better(cost: f32, best: Option<&Choice>) -> bool {
    match best {
        Some(best) => cost < best.cost,
        None => true,
    }
}

impl<S: Pixel> FrameCoder<'_, S> {
    pub(super) fn price(&self, write: impl FnOnce(&mut Price<'_>)) -> f32 {
        let mut price = Price::new(self.probabilities);
        write(&mut price);
        self.transforms.lambda() * price.total as f32
    }

    /// Squared error that a bit is worth.
    pub(super) fn bit_worth(&self) -> f32 {
        self.transforms.lambda() / PRICE_UNIT as f32
    }

    pub(super) fn skip_price(&self, place: Place, skip: bool) -> f32 {
        let probability = self.probabilities.0[SKIP + self.skip_context(place)];
        self.transforms.lambda() * f32::from(bit_price(skip, probability))
    }

    /// Codes a plane of the residual that `predict_inter` left, block by block, and calls `each` with every one of them. The levels are added
    /// to the reconstruction, which must hold the prediction, only if `is_final`. Returns the cost.
    pub(super) fn inter_plane(
        &mut self,
        place: Place,
        size: BlockSize,
        plane: usize,
        transform: TransformSize,
        is_final: bool,
        mut each: impl FnMut([usize; 2], TransformType, &[i32]),
    ) -> f32 {
        let at = self.geometry(plane, place, size);
        let [left, top] = at.local(plane);
        let visible = at.visible();
        let units = transform.units();
        let kind = Kind {
            size: transform,
            transform: TransformType::Cosine,
            is_chroma: plane > 0,
            is_inter: true,
            more_bits: S::MORE_BITS,
        };
        let mut edges = self.edges;
        let mut cost = 0.0;
        for [x, y] in at.blocks(units) {
            let stride = 4 * at.width;
            let residual = (&self.residuals[plane][4 * (y * stride + x)..], stride);
            let energy = energy_of(residual, 4 * units);
            let context = edges.context(plane, left + x, top + y, units);
            let mut coded = self.transforms.code(kind, residual, energy, context);
            cost += coded.distortion + self.transforms.lambda() * coded.price as f32;
            if is_final {
                let (samples, stride) = samples_at_mut(&mut self.recon.planes[plane], at.x + x, at.y + y);
                self.transforms
                    .reconstruct(kind, &mut coded, Output { samples, stride });
                each([x, y], kind.transform, self.transforms.levels(&coded));
            }
            let inside = [visible[0] - x, visible[1] - y];
            edges.set(plane, [left + x, top + y], [units; 2], inside, coded.count > 0);
        }
        cost
    }

    fn area(&self, place: Place, size: BlockSize, plane: usize, transform: TransformSize, [x, y]: [usize; 2]) -> Area {
        let at = self.geometry(plane, place, size);
        Area {
            x: 4 * (at.x + x),
            y: 4 * (at.y + y),
            size: transform,
            has_left: place.0 > self.tile.start || x > 0,
            has_above: place.1 > 0 || y > 0,
            has_right: x + transform.units() < at.width,
            plane_width: 4 * at.plane_width,
            plane_height: 4 * at.plane_height,
        }
    }

    /// The intra modes with the smallest differences to the source in the given planes first, each with the difference. Inside of the block
    /// the source stands for the reconstruction.
    fn ranked_modes(
        &mut self,
        place: Place,
        size: BlockSize,
        planes: std::ops::Range<usize>,
        transform: TransformSize,
    ) -> [(f32, Mode); Mode::INTRA.len()] {
        let mut ranked = Mode::INTRA.map(|mode| (0.0, mode));
        for plane in planes {
            let at = self.geometry(plane, place, size);
            let source = &self.source.planes[plane];
            let recon = &mut self.recon.planes[plane];
            copy_block(
                samples_at(source, at.x, at.y),
                (4 * at.width, 4 * at.height),
                samples_at_mut(recon, at.x, at.y),
            );
            let side = 4 * transform.units();
            for block in at.blocks(transform.units()) {
                let area = self.area(place, size, plane, transform, block);
                let edge = Edge::new(&self.recon.planes[plane], &area);
                let source = samples_at(source, at.x + block[0], at.y + block[1]);
                for (difference, mode) in &mut ranked {
                    let mut prediction = [S::default(); TRANSFORM * TRANSFORM];
                    intra::predict(&edge, &area, *mode, &mut prediction, TRANSFORM);
                    *difference += S::satd_of_any(source, (&prediction, TRANSFORM), (side, side)) as f32;
                }
            }
        }
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        ranked
    }

    /// Predicts, codes and reconstructs a plane block by block and calls `each` with every one of them. Returns the cost.
    pub(super) fn intra_plane(
        &mut self,
        place: Place,
        size: BlockSize,
        (plane, mode): (usize, Mode),
        transform: TransformSize,
        mut each: impl FnMut([usize; 2], TransformType, &[i32]),
    ) -> f32 {
        let at = self.geometry(plane, place, size);
        let [left, top] = at.local(plane);
        let visible = at.visible();
        let units = transform.units();
        let side = 4 * units;
        let kind = Kind {
            size: transform,
            transform: if plane > 0 {
                TransformType::Cosine
            } else {
                TransformType::of_luma(mode, transform)
            },
            is_chroma: plane > 0,
            is_inter: false,
            more_bits: S::MORE_BITS,
        };
        let mut edges: Edges = self.edges;
        let mut cost = 0.0;
        for [x, y] in at.blocks(units) {
            let area = self.area(place, size, plane, transform, [x, y]);
            let recon = &mut self.recon.planes[plane];
            let edge = Edge::new(recon, &area);
            let source = samples_at(&self.source.planes[plane], at.x + x, at.y + y);
            let (target, stride) = samples_at_mut(recon, at.x + x, at.y + y);
            intra::predict(&edge, &area, mode, target, stride);
            let differences = &mut self.residuals[plane];
            let energy = S::residual(source, (target, stride), (side, side), differences);
            let context = edges.context(plane, left + x, top + y, units);
            let mut coded: Coded = self.transforms.code(kind, (differences, side), energy as f32, context);
            cost += coded.distortion + self.transforms.lambda() * coded.price as f32;
            let output = Output {
                samples: target,
                stride,
            };
            self.transforms.reconstruct(kind, &mut coded, output);
            each([x, y], kind.transform, self.transforms.levels(&coded));
            let inside = [visible[0] - x, visible[1] - y];
            edges.set(plane, [left + x, top + y], [units; 2], inside, coded.count > 0);
        }
        cost
    }

    /// The best intra prediction, unless its difference to the source is above `limit`.
    fn best_intra(&mut self, place: Place, size: BlockSize, limit: f32) -> Option<Choice> {
        let largest = size.max_transform();
        let ranked = self.ranked_modes(place, size, 0..1, largest);
        if ranked[0].0 > limit {
            return None;
        }
        let modes_price = |coder: &Self, modes: [Mode; 2]| {
            coder.price(|sink| coder.write_modes(sink, place, size, Prediction::Intra(modes)))
        };
        let transform_price =
            |coder: &Self, transform| coder.price(|sink| coder.write_transform(sink, place, size, transform));
        let mut luma = (f32::INFINITY, Mode::Dc, largest);
        for (_, mode) in ranked.into_iter().take(self.effort.intra_candidates) {
            let price = modes_price(self, [mode, Mode::Dc]) + transform_price(self, largest);
            let cost = price + self.intra_plane(place, size, (0, mode), largest, |_, _, _| {});
            if cost < luma.0 {
                luma = (cost, mode, largest);
            }
        }
        let mode = luma.1;
        for transform in transforms(size, self.effort.smaller_transforms).skip(1) {
            let price = modes_price(self, [mode, Mode::Dc]) + transform_price(self, transform);
            let cost = price + self.intra_plane(place, size, (0, mode), transform, |_, _, _| {});
            if cost >= luma.0 {
                break;
            }
            luma = (cost, mode, transform);
        }
        let (_, mode, transform) = luma;
        let luma_cost = luma.0 - modes_price(self, [mode, Mode::Dc]) + self.skip_price(place, false);
        let small = size.chroma_transform(transform);
        let ranked = self.ranked_modes(place, size, 1..PLANES, small);
        let mut best: Option<Choice> = None;
        for (_, chroma) in ranked.into_iter().take(CHROMA_CANDIDATES) {
            let cost = luma_cost
                + modes_price(self, [mode, chroma])
                + (1..PLANES)
                    .map(|plane| self.intra_plane(place, size, (plane, chroma), small, |_, _, _| {}))
                    .sum::<f32>();
            if is_better(cost, best.as_ref()) {
                best = Some(Choice {
                    prediction: Prediction::Intra([mode, chroma]),
                    transform,
                    skip: false,
                    cost,
                });
            }
        }
        best
    }

    /// The best way to predict a block; the vectors that are found for it are left in `hints`. The reconstruction inside of the block is left
    /// undefined.
    pub(super) fn choose(&mut self, place: Place, size: BlockSize, hints: &mut Hints) -> Option<Choice> {
        if self.is_key() {
            return self.best_intra(place, size, f32::INFINITY);
        }
        let (inter, difference) = self.best_inter(place, size, hints)?;
        let intra = if inter.skip {
            None
        } else {
            self.best_intra(place, size, INTRA_LIMIT * difference)
        };
        Some(intra.filter(|intra| intra.cost < inter.cost).unwrap_or(inter))
    }
}
