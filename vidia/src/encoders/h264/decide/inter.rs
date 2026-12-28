//! The best way to predict a macroblock from other pictures.

use super::{Choice, Decision, STRONG_BIAS};
use crate::encoders::h264::{
    motion::{Motion, Partition, Shape, Split, Vector},
    motion_syntax::write_partition,
    picture::{CHROMA_MB, ChromaMode, MB, Samples},
    rebuild::{add_chroma, add_luma},
    reference::Movement,
    search::{Field, Found, Search},
    syntax::{Kind, LUMA_CBP_ALL, Levels, Macroblock, write_skip, write_transform_size},
};

const QUADRANT_TYPE_BITS: u32 = 4;
/// Farther pictures are not searched when the nearest one leaves less than this many weighted bits of differences.
const GOOD_ENOUGH_BITS: u32 = 24;

/// A skipped macroblock that costs less than this many weighted bits is taken without a search.
const SKIP_BITS: f32 = 12.0;

/// Cost of a vector that was not searched to the end.
const UNLIKELY: u32 = u32::MAX / 2;

/// A way to predict the macroblock whose levels are known.
pub(super) struct Trial {
    pub(super) mb: Macroblock,
    pub(super) prediction: Samples,
    pub(super) cost: f32,
}

/// What the search found in one picture.
struct Searched {
    ref_idx: u8,
    /// Weighted bits of the index.
    price: u32,
    field: Field,
    /// For the whole macroblock, with the price.
    whole: Found,
}

impl Searched {
    /// Differences at whole positions and the weighted bits.
    const fn guess(&self, shape: Shape) -> u32 {
        self.field.get(shape).cost + self.price
    }
}

pub(super) const fn reference_bits(ref_idx: usize, references: usize) -> u32 {
    if references < 2 { 0 } else { ref_idx as u32 + 1 }
}

impl Decision<'_> {
    /// The divisions that are looked at.
    pub(super) fn splits(&self) -> impl Iterator<Item = Split> + use<> {
        let count = if self.effort.splits > 0 { 3 } else { 0 };
        [Split::Wide, Split::Tall, Split::Quad].into_iter().take(count)
    }

    pub(super) fn search(&self, list: usize, ref_idx: usize) -> Search<'_> {
        Search {
            source: &self.source.luma,
            reference: &self.lists[list][ref_idx].samples,
            mbx: self.mbx,
            mby: self.mby,
            bit: self.motion_bit,
            other: None,
        }
    }

    /// Luma of one part from one picture into its place in `out`.
    pub(super) fn predict_luma(&self, shape: Shape, source: (usize, usize, Vector), out: &mut [u8; MB * MB]) {
        let (list, ref_idx, vector) = source;
        let (left, top, _) = shape.rect();
        let (left, top) = (left as usize, top as usize);
        let (width, height) = shape.size();
        let mut scratch = [0; MB * MB];
        let (samples, stride) = self.lists[list][ref_idx].samples.luma(
            self.mbx * MB + left,
            self.mby * MB + top,
            vector,
            (width, height),
            &mut scratch,
        );
        for (to, from) in out[top * MB + left..]
            .chunks_mut(MB)
            .zip(samples.chunks(stride))
            .take(height)
        {
            to[..width].copy_from_slice(&from[..width]);
        }
    }

    fn predict_from(&self, shape: Shape, source: (usize, usize, Vector), out: &mut Samples) {
        self.predict_luma(shape, source, &mut out.luma);
        let (list, ref_idx, vector) = source;
        let (left, top, _) = shape.rect();
        let (left, top) = (left as usize / 2, top as usize / 2);
        let (width, height) = shape.size();
        for (plane, out) in out.chroma.iter_mut().enumerate() {
            self.lists[list][ref_idx].samples.chroma(
                plane,
                self.mbx * CHROMA_MB + left,
                self.mby * CHROMA_MB + top,
                vector,
                (width / 2, height / 2),
                &mut out[top * CHROMA_MB + left..],
            );
        }
    }

    fn predict(&self, partition: &Partition) -> Samples {
        let mut out = Samples::EMPTY;
        let uniform = partition.motion == [partition.motion[0]; 4];
        let shapes = if uniform { Split::Whole } else { partition.split }.shapes();
        for &shape in shapes {
            let mut sources = partition.motion[shape.first_quadrant()].sources();
            if let Some(source) = sources.next() {
                self.predict_from(shape, source, &mut out);
            }
            if let Some(source) = sources.next() {
                let mut other = Samples::EMPTY;
                self.predict_from(shape, source, &mut other);
                out.mix(&other, shape);
            }
        }
        out
    }

    /// The cheapest levels for one partition, if it costs less than `limit`.
    pub(super) fn try_partition(&self, partition: Partition, limit: f32) -> Option<Trial> {
        let around = &self.setting.around;
        let prediction = self.predict(&partition);
        let chroma = self.chroma(&prediction.chroma, false);
        let header = self.price(|sink| {
            write_skip(sink, &self.setting, false);
            write_partition(sink, &self.setting, &partition);
        });
        let mut mb = Macroblock {
            kind: Kind::Inter(partition),
            chroma_mode: ChromaMode::Dc,
            transform8: false,
            cbp: chroma.cbp << 4,
            levels: Levels {
                chroma_dc: chroma.dc,
                chroma: chroma.ac,
                ..Levels::NONE
            },
        };
        let others = header + chroma.cost;
        let mut cost = limit - others;
        let mut is_better = false;
        let mut empty = 0.0;
        for large in [true, false] {
            let is_wanted = if large {
                self.large_transform
            } else {
                !self.large_transform || self.effort.has_both_transforms
            };
            if !is_wanted {
                continue;
            }
            let Some(luma) = self.inter_luma(&prediction.luma, large, cost) else {
                continue;
            };
            empty = luma.empty;
            let mut total = luma.cost;
            if luma.cbp != 0 {
                total += self.price(|sink| write_transform_size(sink, around, large));
                if large && self.habits.large_transform {
                    total -= STRONG_BIAS;
                }
            }
            if total < cost {
                (cost, is_better) = (total, true);
                mb.transform8 = large && luma.cbp != 0;
                mb.cbp = mb.cbp & !LUMA_CBP_ALL | luma.cbp;
                mb.levels.luma = luma.levels;
            }
        }
        cost += others;
        let without = Macroblock {
            cbp: 0,
            transform8: false,
            levels: Levels::NONE,
            ..mb
        };
        let skipped = without.is_skipped(&self.setting);
        if skipped {
            let skip_cost = empty + chroma.empty + self.price(|sink| write_skip(sink, &self.setting, true));
            if skip_cost < cost {
                return Some(Trial {
                    mb: without,
                    prediction,
                    cost: skip_cost,
                });
            }
        }
        is_better.then_some(Trial { mb, prediction, cost })
    }

    /// Vectors worth a look for a picture: those around the macroblock, here and in another picture, stretched to the distance.
    pub(super) fn starts(&self, list: usize, ref_idx: usize, known: Option<Movement>) -> Vec<Vector> {
        let around = &self.setting.around;
        let mut starts = vec![around.predict_whole(list, ref_idx as i8)];
        if !self.setting.is_b() {
            starts.push(around.skip_vector());
        }
        let distance = (self.number - self.lists[list][ref_idx].number) as i32;
        let stretch = |(vector, over): Movement| (vector.0 * distance / over, vector.1 * distance / over);
        starts.extend(known.map(stretch));
        let neighbours = [around.left, around.top, around.top_left, around.top_right];
        starts.extend(
            neighbours
                .into_iter()
                .flatten()
                .filter(|info| info.motion[3].uses(list))
                .map(|info| info.motion[3].vectors[list]),
        );
        starts.extend(self.movements.iter().flatten().copied().map(stretch));
        starts
    }

    /// The best pictures and vectors of a split and their cost, when its whole positions promise something. `best` is what the whole macroblock
    /// is predicted from.
    fn split(&self, searched: &[Searched], best: &Searched, split: Split) -> Option<(Partition, u32)> {
        let shapes = split.shapes();
        let nearest = |shape: Shape| searched.iter().min_by_key(|searched| searched.guess(shape));
        let guess: u32 = shapes
            .iter()
            .filter_map(|&shape| Some(nearest(shape)?.guess(shape)))
            .sum();
        if guess as f32 >= best.guess(Shape::Whole) as f32 * self.effort.split_promise {
            return None;
        }
        let around = &self.setting.around;
        let whole_motion = Motion::one(0, best.ref_idx, best.whole.vector);
        let mut motion = [whole_motion; 4];
        let mut total = 0;
        for &shape in shapes {
            let from = nearest(shape)?;
            let predicted = around.predict(shape, &motion, 0, from.ref_idx as i8);
            let starts = [from.field.get(shape).vector, from.whole.vector, predicted];
            let found = self
                .search(0, usize::from(from.ref_idx))
                .fractions(shape, &starts, predicted);
            shape.fill(&mut motion, Motion::one(0, from.ref_idx, found.vector));
            total += found.cost + from.price;
        }
        if split == Split::Quad {
            total += QUADRANT_TYPE_BITS * self.motion_bit;
        }
        (motion != [whole_motion; 4]).then_some((Partition::of(split, motion), total))
    }

    /// Searches the pictures one after another until one is good enough; also gives the place of the best one for the whole macroblock.
    fn search_all(&self, skip: Vector) -> (Vec<Searched>, usize) {
        let forced = self.habits.far_reference;
        let count = self.lists[0].len();
        let looked_at = if forced {
            count
        } else {
            count.min(self.effort.references)
        };
        let mut searched: Vec<Searched> = Vec::with_capacity(count);
        let mut best = 0;
        for ref_idx in 0..looked_at {
            let known = searched.get(best);
            if known.is_some_and(|known| known.whole.cost < GOOD_ENOUGH_BITS * self.motion_bit) && !forced {
                break;
            }
            let search = self.search(0, ref_idx);
            let predicted = self.setting.around.predict_whole(0, ref_idx as i8);
            // steady motion reaches further back in proportion
            let steady = known.map(|known| {
                let distance = self.number - self.lists[0][usize::from(known.ref_idx)].number;
                (known.whole.vector, distance as i32)
            });
            let field = search.whole_positions(&self.starts(0, ref_idx, steady), predicted);
            let starts = [field.get(Shape::Whole).vector, predicted, skip];
            let nearly = field.get(Shape::Whole);
            let is_promising = known.is_none_or(|known| {
                let best = known.field.get(Shape::Whole).cost as f32;
                nearly.cost as f32 <= best * self.effort.reference_promise
            });
            let mut whole = if is_promising {
                search.fractions(Shape::Whole, &starts, predicted)
            } else {
                Found {
                    cost: UNLIKELY,
                    ..nearly
                }
            };
            let price = reference_bits(ref_idx, count) * self.motion_bit;
            whole.cost += price;
            if known.is_none_or(|known| whole.cost < known.whole.cost) || forced {
                best = ref_idx;
            }
            searched.push(Searched {
                ref_idx: ref_idx as u8,
                price,
                field,
                whole,
            });
        }
        (searched, best)
    }

    /// The best prediction from other pictures, or from this one where that is cheaper.
    pub(super) fn inter(&self) -> Choice {
        let skip = self.setting.around.skip_vector();
        let forced = self.habits.far_reference;
        let nearest = self.search(0, 0);
        let mut best: Option<Trial> = nearest
            .allows(skip)
            .then(|| self.try_partition(Partition::whole(Motion::one(0, 0, skip)), f32::INFINITY))
            .flatten();
        if let Some(trial) = &best
            && trial.mb.is_skipped(&self.setting)
            && trial.cost < SKIP_BITS * self.effort.skip * self.bit
            && !forced
        {
            return self.finish(trial);
        }
        let (searched, chosen) = self.search_all(skip);
        let mut differences = u32::MAX;
        if let Some(chosen) = searched.get(chosen) {
            let found = chosen.whole;
            differences = found.cost;
            let mut consider = |partition: Partition| {
                let known = best.as_ref().filter(|_| !forced);
                let limit = known.map_or(f32::INFINITY, |trial| trial.cost);
                if let Some(trial) = self.try_partition(partition, limit) {
                    best = Some(trial);
                }
            };
            if chosen.ref_idx > 0 || found.vector != skip {
                consider(Partition::whole(Motion::one(0, chosen.ref_idx, found.vector)));
            }
            let mut splits = Vec::with_capacity(3);
            for split in self.splits() {
                if let Some((partition, cost)) = self.split(&searched, chosen, split)
                    && (cost as f32) < found.cost as f32 * (1.0 + self.effort.split_slack)
                {
                    differences = differences.min(cost);
                    splits.push((cost, partition));
                }
            }
            splits.sort_unstable_by_key(|&(cost, _)| cost);
            for (_, partition) in splits.into_iter().take(self.effort.splits) {
                consider(partition);
            }
        }
        self.or_intra(best, differences)
    }

    /// The best trial, or what the picture itself gives when that may be better than the smallest `differences` found.
    pub(super) fn or_intra(&self, best: Option<Trial>, differences: u32) -> Choice {
        let limit = best.as_ref().map_or(f32::INFINITY, |trial| trial.cost);
        if (best.is_none() || self.intra_estimate() / 100 * self.effort.intra_percent < differences)
            && let Some(intra) = self.intra(limit)
        {
            return intra;
        }
        best.map_or_else(
            || self.intra(f32::INFINITY).expect("no limit"),
            |trial| self.finish(&trial),
        )
    }

    pub(super) fn finish(&self, trial: &Trial) -> Choice {
        let mut samples = trial.prediction;
        if trial.mb.cbp & LUMA_CBP_ALL != 0 {
            add_luma(&mut samples.luma, &trial.mb, self.qp);
        }
        add_chroma(&mut samples, &trial.mb, self.qp);
        Choice {
            mb: trial.mb.clone(),
            samples,
        }
    }
}
