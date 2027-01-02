//! Prediction units: their motion and the samples from other pictures, ITU-T H.265 clauses 7.3.8.6, 7.3.8.9 and
//! 8.5.3.3.

use crate::decoders::hevc::{
    blend::{Target, average, copy, store_mean, store_one, store_weighted, store_weighted_pair},
    coding_unit::CodingUnit,
    context_tables::context,
    current_picture::gather,
    fault::{Fault, Outcome},
    format::{Format, Sample},
    interpolation::{BEFORE_CHROMA, BEFORE_LUMA, BlockSize, Fraction, Source, interpolate_chroma, interpolate_luma},
    motion::PredictionBlock,
    picture::{Motion, Vector, WorkPlane},
    scratch::{PADDED_SIDE, Scratch},
    slice_decoder::SliceDecoder,
    slice_header::SliceKind,
};

impl<F: Format> SliceDecoder<'_, F> {
    /// Reads and predicts one part of a unit. Tells whether its motion was merged.
    pub fn decode_prediction(&mut self, unit: &CodingUnit, part: usize, is_skipped: bool) -> Outcome<bool> {
        let quarter = unit.side() / 4;
        let [x, y, width, height] = unit.partition.parts()[part].map(|place| place * quarter);
        let block = PredictionBlock {
            x: unit.x + x,
            y: unit.y + y,
            width,
            height,
            part,
        };
        let is_merged = is_skipped || self.arithmetic.bin(context::MERGE);
        let mut motion;
        if is_merged {
            let index = self.parse_merge_index();
            motion = if self.work.has_motion {
                self.merge(unit, &block, index)
            } else {
                Motion::UNKNOWN
            };
        } else {
            motion = Motion::NONE;
            self.parse_motion(unit, &block, &mut motion)?;
        }
        if self.work.has_motion {
            self.limit_references(&block, &mut motion);
        }
        self.fill_motion(block.x, block.y, (width, height), motion);
        self.compensate(unit, &block, &motion)?;
        Ok(is_merged)
    }

    fn parse_merge_index(&mut self) -> usize {
        let last = self.slice.header.merge_candidates - 1;
        if last == 0 || !self.arithmetic.bin(context::MERGE_INDEX) {
            return 0;
        }
        (1..last).find(|_| !self.arithmetic.bypass()).unwrap_or(last)
    }

    /// Fills `motion`, which is that of no prediction before. It is not returned in an [`Outcome`], because the processor
    /// would have to wait until the small writes to it are done before it could copy it as a whole.
    fn parse_motion(&mut self, unit: &CodingUnit, block: &PredictionBlock, motion: &mut Motion) -> Outcome<()> {
        const LAST_DIRECTION_CONTEXT: usize = 4;
        let header = self.slice.header;
        let mut uses = [true, false];
        if header.kind == SliceKind::Bidirectional {
            let depth = (self.slice.sequence.log2_ctb - unit.log2_side) as usize;
            if !block.is_smallest() && self.arithmetic.bin(context::DIRECTION + depth) {
                uses = [true, true];
            } else if self.arithmetic.bin(context::DIRECTION + LAST_DIRECTION_CONTEXT) {
                uses = [false, true];
            }
        }
        let mut differences = [(0, 0); 2];
        let mut uses_second = [false; 2];
        for list in 0..2 {
            if !uses[list] {
                continue;
            }
            motion.references[list] = self.parse_reference(header.active[list]);
            if !(list == 1 && header.has_zero_second_difference && uses[0]) {
                differences[list] = self.parse_difference()?;
            }
            uses_second[list] = self.arithmetic.bin(context::PREDICTOR);
        }
        if !self.work.has_motion {
            *motion = Motion::UNKNOWN;
            return Ok(());
        }
        for list in 0..2 {
            if uses[list] {
                let reference = motion.references[list];
                let Vector { x, y } = self.predict_vector(unit, block, (list, reference), uses_second[list]);
                let shift = if self.has_whole_vectors(list, reference) { 2 } else { 0 };
                let sum = |start: i16, difference: i32| (((i32::from(start) >> shift) + difference) << shift) as i16;
                motion.vectors[list] = Vector {
                    x: sum(x, differences[list].0),
                    y: sum(y, differences[list].1),
                };
                motion.slots[list] = self.slot(list, reference);
            }
        }
        Ok(())
    }

    /// `ref_idx_l0` and `ref_idx_l1`
    fn parse_reference(&mut self, active: usize) -> i8 {
        const WITH_CONTEXT: usize = 2;
        let last = active - 1;
        let arithmetic = &mut self.arithmetic;
        let index = (0..last).find(|&index| {
            let is_more = if index < WITH_CONTEXT {
                arithmetic.bin(context::REFERENCE_INDEX + index)
            } else {
                arithmetic.bypass()
            };
            !is_more
        });
        index.unwrap_or(last) as i8
    }

    /// `mvd_coding()`
    fn parse_difference(&mut self) -> Outcome<(i32, i32)> {
        let arithmetic = &mut self.arithmetic;
        let is_set = [
            arithmetic.bin(context::DIFFERENCE_ABOVE_0),
            arithmetic.bin(context::DIFFERENCE_ABOVE_0),
        ];
        let is_large = is_set.map(|is_set| is_set && arithmetic.bin(context::DIFFERENCE_ABOVE_1));
        let mut value = |index: usize| -> Outcome<i32> {
            if !is_set[index] {
                return Ok(0);
            }
            let mut magnitude = 1;
            if is_large[index] {
                magnitude = 2;
                let mut order = 1;
                while arithmetic.bypass() {
                    magnitude += 1 << order;
                    order += 1;
                    if order > 16 {
                        return Err(Fault::Invalid("HEVC motion vector"));
                    }
                }
                magnitude += arithmetic.bypass_bits(order) as i32;
            }
            Ok(if arithmetic.bypass() { -magnitude } else { magnitude })
        };
        Ok((value(0)?, value(1)?))
    }

    /// Predicts the samples of all planes of a block.
    fn compensate(&mut self, unit: &CodingUnit, block: &PredictionBlock, motion: &Motion) -> Outcome<()> {
        const MISSING: Fault = Fault::Invalid("reference of an HEVC block");
        let sequence = self.slice.sequence;
        let lists = self.slice.lists;
        for list in 0..2 {
            let entry = self.entry(list, motion.references[list]);
            if entry.is_some_and(|entry| entry.is_current) {
                self.check_source(unit, block, motion.vectors[list])?;
            }
        }
        for (list, &reference) in lists.iter().zip(&motion.references) {
            if usize::try_from(reference).is_ok_and(|index| index >= list.len()) {
                return Err(MISSING);
            }
        }
        if !self.work.has_samples {
            return Ok(());
        }
        let planes = if sequence.chroma_format == 0 { 1 } else { 3 };
        for plane in 0..planes {
            let size = self.work.planes[plane].size;
            let block_size = BlockSize {
                width: block.width >> size.across,
                height: block.height >> size.down,
            };
            let depth = sequence.depths[usize::from(plane > 0)];
            let weights = self.slice.header.weights.as_ref();
            let place = |list: usize| {
                let place = || Place::new(block, motion.vectors[list], plane, (size.across, size.down));
                motion.uses(list).then(place)
            };
            // `map` of an array moves the values as a whole, for which the processor has to wait for the writes before
            let places = [place(0), place(1)];
            // the samples themselves are the prediction, or their mean
            let is_direct = weights.is_none() && places.iter().flatten().all(|place| place.fraction.is_none());
            for (list, place) in places.iter().enumerate() {
                if let Some(place) = place {
                    let entry = lists[list].get(motion.references[list] as usize).ok_or(MISSING)?;
                    let Scratch {
                        predictions,
                        rows,
                        padded,
                        ..
                    } = &mut *self.scratch;
                    let before = if plane == 0 { BEFORE_LUMA } else { BEFORE_CHROMA };
                    let source = if entry.is_current {
                        gather(&self.work.planes[plane], place, block_size, before, padded)
                    } else {
                        let reference = ReferencePlane {
                            rows: &entry.picture.planes[plane],
                            width: size.width as isize,
                            height: size.height as isize,
                        };
                        locate(&reference, place, block_size, before, padded)
                    };
                    if is_direct {
                        let target = target(&mut self.work.planes[plane], block, depth);
                        let samples = &source.samples[source.start..];
                        if list == 1 && motion.uses(0) {
                            average(target, block_size, samples, source.stride);
                        } else {
                            copy(target, block_size, samples, source.stride);
                        }
                        continue;
                    }
                    let prediction = &mut predictions[list];
                    if plane == 0 {
                        interpolate_luma(source, block_size, place.fraction, depth, rows, prediction);
                    } else {
                        interpolate_chroma(source, block_size, place.fraction, depth, rows, prediction);
                    }
                }
            }
            if is_direct {
                continue;
            }
            let [first, second] = &self.scratch.predictions;
            let target = target(&mut self.work.planes[plane], block, depth);
            let weight =
                |list: usize| weights.map(|weights| weights.entries[list][motion.references[list] as usize][plane]);
            let denominator = weights.map_or(0, |weights| weights.log2_denominators[usize::from(plane > 0)]);
            match (motion.uses(0), motion.uses(1)) {
                (true, true) => match (weight(0), weight(1)) {
                    (Some(one), Some(other)) => {
                        store_weighted_pair(target, block_size, [first, second], [one, other], denominator);
                    }
                    _ => store_mean(target, block_size, first, second),
                },
                (uses_first, _) => {
                    let (list, prediction) = if uses_first { (0, first) } else { (1, second) };
                    match weight(list) {
                        Some(weight) => store_weighted(target, block_size, prediction, weight, denominator),
                        None => store_one(target, block_size, prediction),
                    }
                }
            }
        }
        Ok(())
    }
}

fn target<'a, S: Sample>(plane: &'a mut WorkPlane<S>, block: &PredictionBlock, depth: u32) -> Target<'a, S> {
    let (stride, size) = (plane.stride, plane.size);
    Target {
        samples: plane.at(block.x >> size.across, block.y >> size.down),
        stride,
        depth,
    }
}

struct ReferencePlane<'a, S> {
    rows: &'a crate::decoders::hevc::shared::SharedRows<S>,
    width: isize,
    height: isize,
}

/// Where a prediction comes from.
pub struct Place {
    pub x: isize,
    pub y: isize,
    pub fraction: Fraction,
}

impl Place {
    /// Formulas 8-214 to 8-221. Vectors count quarters of luma samples.
    fn new(block: &PredictionBlock, vector: Vector, plane: usize, (across, down): (u32, u32)) -> Self {
        let place = |start: usize, vector: i16, shift: u32| {
            let vector = isize::from(vector);
            if plane == 0 {
                (start as isize + (vector >> 2), (vector & 3) as usize)
            } else {
                let eighths = vector << (1 - shift);
                ((start >> shift) as isize + (eighths >> 3), (eighths & 7) as usize)
            }
        };
        let ((x, fraction_x), (y, fraction_y)) = (place(block.x, vector.x, across), place(block.y, vector.y, down));
        Self {
            x,
            y,
            fraction: Fraction {
                x: fraction_x,
                y: fraction_y,
            },
        }
    }
}

/// A block of a reference with the margin that its interpolation needs. Samples outside of the picture repeat its border,
/// these blocks are put together in `padded`.
fn locate<'a, S: Sample>(
    reference: &ReferencePlane<'a, S>,
    place: &Place,
    size: BlockSize,
    before: usize,
    padded: &'a mut [S],
) -> Source<'a, S> {
    let margin = |fraction: usize| {
        if fraction > 0 {
            (before as isize, before as isize + 1)
        } else {
            (0, 0)
        }
    };
    let (margin_x, margin_y) = (margin(place.fraction.x), margin(place.fraction.y));
    let (left, right) = (place.x - margin_x.0, place.x + size.width as isize + margin_x.1);
    let (top, bottom) = (place.y - margin_y.0, place.y + size.height as isize + margin_y.1);
    let stride = reference.rows.stride();
    let is_inside = left >= 0 && top >= 0 && right <= reference.width && bottom <= reference.height;
    if is_inside {
        Source {
            samples: reference.rows.read(top as usize..bottom as usize),
            start: margin_y.0 as usize * stride + place.x as usize,
            stride,
        }
    } else {
        let clamp_x = |x: isize| x.clamp(0, reference.width - 1) as usize;
        let clamp_y = |y: isize| y.clamp(0, reference.height - 1) as usize;
        let first = clamp_y(top);
        let samples = reference.rows.read(first..clamp_y(bottom - 1) + 1);
        // part of the columns that needs no repetition
        let (from, to) = (left.clamp(0, reference.width), right.clamp(0, reference.width));
        for (y, target) in (top..bottom).zip(padded.chunks_mut(PADDED_SIDE)) {
            let row = &samples[(clamp_y(y) - first) * stride..];
            let target = &mut target[..(right - left) as usize];
            if from < to {
                let (start, end) = ((from - left) as usize, (to - left) as usize);
                target[..start].fill(row[0]);
                target[start..end].copy_from_slice(&row[from as usize..to as usize]);
                target[end..].fill(row[clamp_x(right - 1)]);
            } else {
                target.fill(row[clamp_x(left)]);
            }
        }
        Source {
            samples: padded,
            start: margin_y.0 as usize * PADDED_SIDE + margin_x.0 as usize,
            stride: PADDED_SIDE,
        }
    }
}
