//! Inter macroblocks of SP slices and SI macroblocks, clause 8.6: the prediction itself is quantised, so that pictures which
//! were predicted from different ones come out the same.

use super::{
    canvas::{BLOCKS, Kind},
    slice::SliceDecoder,
};
use crate::decoders::h264::{
    entropy::Entropy,
    picture::{Coefficient, Sample},
    scaling::{Shift, chroma_quantiser},
    slice_header::SliceKind,
    transform,
};

const OCTAVE: i32 = 6;
const LAST_BLOCK: usize = 16;

/// Factors for places with two even indices, two odd ones and the others: `LevelScale2`, equation 8-419.
static QUANTISING: [[i64; 3]; OCTAVE as usize] = [
    [13107, 5243, 8066],
    [11916, 4660, 7490],
    [10082, 4194, 6554],
    [9362, 3647, 5825],
    [8192, 3355, 5243],
    [7282, 2893, 4559],
];
/// `A`, equation 8-417.
const WEIGHTS: [i64; 3] = [16, 25, 20];

const fn class(place: usize) -> usize {
    match (place / 4 % 2, place % 2) {
        (0, 0) => 0,
        (1, 1) => 1,
        _ => 2,
    }
}

/// Clause 8.6.1 when the levels are added before quantising, or clause 8.6.2 when they are added after it.
#[derive(Clone, Copy)]
struct Step<'a> {
    /// Quantiser of the levels.
    quantiser: usize,
    /// Quantiser of the sum, `QS`.
    target: usize,
    scales: &'a [[i32; 16]; OCTAVE as usize],
    is_switching: bool,
}

impl Step<'_> {
    /// Quantises a transformed prediction together with its level. `extra` is one for the sums of four coefficients.
    fn quantise(&self, predicted: i64, level: i64, place: usize, extra: u32) -> i64 {
        const FRACTION: u32 = 15;
        const LEVEL_FRACTION: u32 = 10;
        let factor = QUANTISING[self.target % OCTAVE as usize][class(place)];
        let fraction = FRACTION + extra + (self.target / OCTAVE as usize) as u32;
        let quantised = |value: i64| value.signum() * ((value.abs() * factor + (1 << (fraction - 1))) >> fraction);
        if self.is_switching {
            return quantised(predicted) + level;
        }
        let scale = i64::from(self.scales[self.quantiser % OCTAVE as usize][place]) * WEIGHTS[class(place)];
        let level = ((level * scale) << (self.quantiser / OCTAVE as usize)) >> (LEVEL_FRACTION - extra);
        quantised(predicted + level)
    }
}

/// The transform of equation 8-415, whose result lies column by column.
fn transformed<S: Sample>(samples: &[S], stride: usize) -> [i64; 16] {
    let pass = |values: [i64; 4]| {
        let [a, b, c, d] = values;
        let (outer, inner) = (a + d, b + c);
        let (outer_difference, inner_difference) = (a - d, b - c);
        [
            outer + inner,
            2 * outer_difference + inner_difference,
            outer - inner,
            outer_difference - 2 * inner_difference,
        ]
    };
    let rows: [[i64; 4]; 4] =
        std::array::from_fn(|y| pass(std::array::from_fn(|x| samples[y * stride + x].get().into())));
    let columns: [[i64; 4]; 4] = std::array::from_fn(|x| pass(std::array::from_fn(|y| rows[y][x])));
    std::array::from_fn(|place| columns[place / 4][place % 4])
}

/// The transform of the first coefficients of four blocks, equations 8-427 and 8-430.
fn of_four([a, b, c, d]: [i64; 4]) -> [i64; 4] {
    [a + b + c + d, a - b + c - d, a + b - c - d, a - b - c + d]
}

impl<'a, S: Sample, E: Entropy> SliceDecoder<'a, S, E> {
    /// Replaces the prediction of an inter macroblock with what it and the levels in `coefficients` make.
    pub(super) fn requantise(&mut self) {
        for plane in 0..self.slice.shape.planes() {
            self.requantise_plane(plane);
        }
    }

    fn step_of(&self, plane: usize) -> Step<'a> {
        let header = self.slice.header;
        let is_intra = header.kind.is_intra();
        let target = header.switching_quantiser;
        let target = match plane.checked_sub(1) {
            None => target,
            Some(chroma) => chroma_quantiser((target + self.slice.set.chroma_offsets[chroma]).clamp(0, 51)),
        };
        Step {
            quantiser: self.quantiser_of(plane),
            target: target as usize,
            scales: &self.slice.set.scales.small[plane + if is_intra { 0 } else { 3 }],
            is_switching: header.switches || is_intra,
        }
    }

    /// All blocks of a plane, whose prediction does not depend on each other.
    pub(super) fn requantise_plane(&mut self, plane: usize) {
        const DC_FRACTION: u32 = 5;
        if !self.slice.has_samples {
            return;
        }
        let step = self.step_of(plane);
        let (width, height) = self.slice.shape.block(plane);
        let (start, stride) = self.origin(plane);
        let in_row = width / 4;
        let start_of = |block: usize| start + block / in_row * 4 * stride + block % in_row * 4;
        let blocks = width * height / 16;
        let mut predicted = [[0; 16]; LAST_BLOCK];
        for (block, predicted) in predicted.iter_mut().enumerate().take(blocks) {
            *predicted = transformed(&self.band.samples[start_of(block)..], stride);
        }
        let first = if plane > 0 {
            let levels = self.coefficients[plane].values.as_chunks::<16>().0;
            let scale = i64::from(step.scales[step.target % OCTAVE as usize][0]);
            let sums = of_four(std::array::from_fn(|block| predicted[block][0]));
            let sums = std::array::from_fn(|index| step.quantise(sums[index], levels[index][0].get().into(), 0, 1));
            of_four(sums).map(|value| Some(((value * scale) << (step.target / OCTAVE as usize)) >> DC_FRACTION))
        } else {
            [None; 4]
        };
        for (block, predicted) in predicted.iter().enumerate().take(blocks) {
            let first = first.get(block).copied().flatten();
            self.requantise_block((plane, block), (start_of(block), stride), step, predicted, first);
        }
    }

    /// One block of luma, which the next ones may be predicted from.
    pub(super) fn requantise_small(&mut self, plane: usize, block: usize) {
        if !self.slice.has_samples {
            return;
        }
        let (start, stride) = self.origin(plane);
        let start = start + block / BLOCKS * 4 * stride + block % BLOCKS * 4;
        let predicted = transformed(&self.band.samples[start..], stride);
        self.requantise_block((plane, block), (start, stride), self.step_of(plane), &predicted, None);
    }

    /// `first` is the scaled first coefficient where it was made together with those of other blocks.
    fn requantise_block(
        &mut self,
        (plane, block): (usize, usize),
        (start, stride): (usize, usize),
        step: Step<'_>,
        predicted: &[i64; 16],
        first: Option<i64>,
    ) {
        let scales = &step.scales[step.target % OCTAVE as usize];
        let shift = Shift::new(step.target, Shift::SMALL);
        let levels = &mut self.coefficients[plane].values.as_chunks_mut::<16>().0[block];
        let mut values = [S::Coefficient::default(); 16];
        for (place, value) in values.iter_mut().enumerate() {
            *value = Coefficient::new(match first {
                Some(first) if place == 0 => first as i32,
                _ => {
                    let sum = step.quantise(predicted[place], levels[place].get().into(), place, 0);
                    shift.apply(sum as i32, scales[place])
                }
            });
        }
        *levels = [S::Coefficient::default(); 16];
        let samples = &mut self.band.samples[start..];
        for row in samples.chunks_mut(stride).take(4) {
            row[..4].fill(S::default());
        }
        transform::add_small(&mut values, samples, stride, self.slice.largest);
    }

    /// Whether the prediction of a macroblock of this kind is quantised too.
    pub(super) fn is_requantised(&self, kind: Kind) -> bool {
        match self.slice.header.kind {
            SliceKind::SwitchingP => !kind.is_intra(),
            SliceKind::SwitchingI => kind == Kind::IntraSwitching,
            _ => false,
        }
    }
}
