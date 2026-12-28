//! From predictions to samples, ITU-T H.265 clause 8.5.3.3.4.

use crate::decoders::{
    common::with_avx2,
    hevc::{
        format::{Level, Sample},
        interpolation::{BlockSize, PREDICTION_OFFSET, PREDICTION_STRIDE},
        weights::Weight,
    },
};

/// Where the samples go.
pub struct Target<'a, S> {
    pub samples: &'a mut [S],
    pub stride: usize,
    pub depth: u32,
}

/// `shift1`
fn precision_shift(depth: u32) -> u32 {
    14_u32.saturating_sub(depth).max(2)
}

#[inline(always)]
fn for_rows<S: Sample, L: Level>(
    Target { samples, stride, .. }: Target<'_, S>,
    size: BlockSize,
    [first, second]: [&[L]; 2],
    blend: impl Fn(L, L) -> S,
) {
    let rows = samples.chunks_mut(stride).take(size.height);
    let rows = rows
        .zip(first.chunks(PREDICTION_STRIDE))
        .zip(second.chunks(PREDICTION_STRIDE));
    for ((row, first), second) in rows {
        for ((sample, &one), &other) in row[..size.width].iter_mut().zip(first).zip(second) {
            *sample = blend(one, other);
        }
    }
}

pub fn store_one<S: Sample, L: Level>(target: Target<'_, S>, size: BlockSize, first: &[L]) {
    dispatch(target, size, first, first, Blend::One);
}

pub fn store_mean<S: Sample, L: Level>(target: Target<'_, S>, size: BlockSize, first: &[L], second: &[L]) {
    dispatch(target, size, first, second, Blend::Mean);
}

/// Like [`store_mean`] of two predictions without fractions, the first of which is in the target already.
pub fn average<S: Sample>(target: Target<'_, S>, size: BlockSize, second: &[S], second_stride: usize) {
    let Target { samples, stride, .. } = target;
    with_avx2!(average_rows::<S: Sample>(
        samples: &mut [S],
        stride: usize,
        size: BlockSize,
        second: &[S],
        second_stride: usize,
    ));
}

#[inline(always)]
fn average_rows<S: Sample>(samples: &mut [S], stride: usize, size: BlockSize, second: &[S], second_stride: usize) {
    let rows = samples.chunks_mut(stride).zip(second.chunks(second_stride));
    for (to, from) in rows.take(size.height) {
        for (to, from) in to[..size.width].iter_mut().zip(&from[..size.width]) {
            *to = S::new((to.get() + from.get() + 1) >> 1);
        }
    }
}

/// Formulas 8-275 and 8-276
pub fn store_weighted<S: Sample, L: Level>(
    target: Target<'_, S>,
    size: BlockSize,
    first: &[L],
    weight: Weight,
    log2_denominator: u32,
) {
    dispatch(target, size, first, first, Blend::Weighted(weight, log2_denominator));
}

/// Formula 8-277
pub fn store_weighted_pair<S: Sample, L: Level>(
    target: Target<'_, S>,
    size: BlockSize,
    [first, second]: [&[L]; 2],
    weights: [Weight; 2],
    log2_denominator: u32,
) {
    dispatch(
        target,
        size,
        first,
        second,
        Blend::WeightedPair(weights, log2_denominator),
    );
}

#[derive(Clone, Copy)]
enum Blend {
    One,
    Mean,
    Weighted(Weight, u32),
    WeightedPair([Weight; 2], u32),
}

fn dispatch<S: Sample, L: Level>(target: Target<'_, S>, size: BlockSize, first: &[L], second: &[L], blend: Blend) {
    #[cfg(target_arch = "x86_64")]
    {
        #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
        fn with_avx2<S: Sample, L: Level>(
            target: Target<'_, S>,
            size: BlockSize,
            first: &[L],
            second: &[L],
            blend: Blend,
        ) {
            store(target, size, first, second, blend);
        }
        if crate::decoders::common::simd::has_avx2() {
            // SAFETY: the processor was just asked for these features.
            return unsafe { with_avx2(target, size, first, second, blend) };
        }
    }
    store(target, size, first, second, blend);
}

#[inline(always)]
fn store<S: Sample, L: Level>(target: Target<'_, S>, size: BlockSize, first: &[L], second: &[L], blend: Blend) {
    let shift = precision_shift(target.depth);
    let pair = [first, second];
    let highest = (1 << target.depth) - 1;
    let limited = |value: L| S::new(value.limited(L::new(highest)).get());
    let wide_limited = |value: i32| S::new(value.clamp(0, highest));
    match blend {
        Blend::One => {
            let round = L::new(PREDICTION_OFFSET + (1 << (shift - 1)));
            for_rows(target, size, pair, |value, _| limited(value.plus(round).shifted(shift)));
        }
        Blend::Mean => {
            let round = L::new(2 * PREDICTION_OFFSET + (1 << shift));
            for_rows(target, size, pair, |one, other| {
                limited(one.plus(other).plus(round).shifted(shift + 1))
            });
        }
        Blend::Weighted(weight, log2_denominator) => {
            let shift = shift + log2_denominator;
            let Weight { factor, offset } = weight;
            let round = (1 << (shift - 1)) + factor * PREDICTION_OFFSET;
            for_rows(target, size, pair, |value, _| {
                wide_limited(((value.get() * factor + round) >> shift) + offset)
            });
        }
        Blend::WeightedPair([first, second], log2_denominator) => {
            let shift = shift + log2_denominator;
            let round =
                ((first.offset + second.offset + 1) << shift) + (first.factor + second.factor) * PREDICTION_OFFSET;
            for_rows(target, size, pair, |one, other| {
                wide_limited((one.get() * first.factor + other.get() * second.factor + round) >> (shift + 1))
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: BlockSize = BlockSize { width: 2, height: 1 };

    #[test]
    fn means_of_samples_are_those_of_predictions() {
        for (one, other) in [(0, 0), (0, 1), (254, 255), (255, 255), (7, 200)] {
            let widened = |sample: u8| [(i16::from(sample) << 6) - PREDICTION_OFFSET as i16; PREDICTION_STRIDE];
            let mut results = [[one; 2]; 2];
            let [direct, usual] = &mut results;
            let target = |samples| Target {
                samples,
                stride: 2,
                depth: 8,
            };
            average(target(direct), SIZE, &[other; 2], 2);
            store_mean(target(usual), SIZE, &widened(one), &widened(other));
            assert_eq!(direct, usual);
        }
    }

    #[test]
    fn rounds_and_limits() {
        const OFFSET: i16 = PREDICTION_OFFSET as i16;
        const fn target(samples: &mut [u8]) -> Target<'_, u8> {
            Target {
                samples,
                stride: 2,
                depth: 8,
            }
        }
        let mut samples = [0_u8; 2];
        let mut first = [0_i16; PREDICTION_STRIDE];
        first[..2].copy_from_slice(&[95 - OFFSET, 17000 - OFFSET]);
        let second = [32 - OFFSET; PREDICTION_STRIDE];
        store_one(target(&mut samples), SIZE, &first);
        assert_eq!(samples, [1, 255]);
        store_mean(target(&mut samples), SIZE, &first, &second);
        assert_eq!(samples, [1, 133]);
        let weight = Weight { factor: 2, offset: -1 };
        store_weighted(target(&mut samples), SIZE, &first, weight, 1);
        assert_eq!(samples, [0, 255]);
        store_weighted_pair(target(&mut samples), SIZE, [&first, &second], [weight; 2], 1);
        assert_eq!(samples, [0, 132]);
    }
}
