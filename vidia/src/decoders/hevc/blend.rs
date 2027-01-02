//! From predictions to samples, ITU-T H.265 clause 8.5.3.3.4.

#[cfg(target_arch = "x86_64")]
mod avx2;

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

/// Goes through a row in arrays of 32, 16, 8 and 4 samples, for which the compiler finds vectors, and then one by one:
/// most blocks are narrow.
macro_rules! in_arrays {
    ($step:ident::<$($kind:ty),+>, $to:expr, $from:expr $(, $argument:expr)*) => {{
        let (to, from) = (&mut $to[..], $from);
        let (to, from) = $step::<$($kind),+, 32>(to, from $(, $argument)*);
        let (to, from) = $step::<$($kind),+, 16>(to, from $(, $argument)*);
        let (to, from) = $step::<$($kind),+, 8>(to, from $(, $argument)*);
        let (to, from) = $step::<$($kind),+, 4>(to, from $(, $argument)*);
        $step::<$($kind),+, 1>(to, from $(, $argument)*);
    }};
}

#[inline(always)]
fn blend_arrays<'a, S: Sample, L: Level, const LENGTH: usize>(
    to: &'a mut [S],
    [one, other]: [&'a [L]; 2],
    blend: impl Fn(L, L) -> S + Copy,
) -> (&'a mut [S], [&'a [L]; 2]) {
    let (to, to_rest) = to.as_chunks_mut::<LENGTH>();
    let ((one, one_rest), (other, other_rest)) = (one.as_chunks::<LENGTH>(), other.as_chunks::<LENGTH>());
    for ((to, one), other) in to.iter_mut().zip(one).zip(other) {
        for index in 0..LENGTH {
            to[index] = blend(one[index], other[index]);
        }
    }
    (to_rest, [one_rest, other_rest])
}

#[inline(always)]
fn for_rows<S: Sample, L: Level>(
    Target { samples, stride, .. }: Target<'_, S>,
    size: BlockSize,
    [first, second]: [&[L]; 2],
    blend: impl Fn(L, L) -> S + Copy,
) {
    for y in 0..size.height {
        let row = &mut samples[y * stride..][..size.width];
        let predictions = [first, second].map(|values| &values[y * PREDICTION_STRIDE..][..size.width]);
        in_arrays!(blend_arrays::<S, L>, row, predictions, blend);
    }
}

pub fn store_one<S: Sample, L: Level>(target: Target<'_, S>, size: BlockSize, first: &[L]) {
    #[cfg(target_arch = "x86_64")]
    if let (Some(samples), Some(first)) = (S::bytes_mut(target.samples), L::words(first))
        && crate::decoders::common::simd::has_avx2()
    {
        // SAFETY: the processor was just asked for these features.
        return unsafe { avx2::store_one(samples, target.stride, size, first) };
    }
    dispatch(target, size, first, first, Blend::One);
}

pub fn store_mean<S: Sample, L: Level>(target: Target<'_, S>, size: BlockSize, first: &[L], second: &[L]) {
    #[cfg(target_arch = "x86_64")]
    if let (Some(samples), Some(first), Some(second)) =
        (S::bytes_mut(target.samples), L::words(first), L::words(second))
        && crate::decoders::common::simd::has_avx2()
    {
        // SAFETY: the processor was just asked for these features.
        return unsafe { avx2::store_mean(samples, target.stride, size, first, second) };
    }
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
fn average_arrays<'a, S: Sample, const LENGTH: usize>(to: &'a mut [S], from: &'a [S]) -> (&'a mut [S], &'a [S]) {
    let ((to, to_rest), (from, from_rest)) = (to.as_chunks_mut::<LENGTH>(), from.as_chunks::<LENGTH>());
    for (to, from) in to.iter_mut().zip(from) {
        for index in 0..LENGTH {
            to[index] = S::new((to[index].get() + from[index].get() + 1) >> 1);
        }
    }
    (to_rest, from_rest)
}

#[inline(always)]
fn average_rows<S: Sample>(samples: &mut [S], stride: usize, size: BlockSize, second: &[S], second_stride: usize) {
    for y in 0..size.height {
        let to = &mut samples[y * stride..][..size.width];
        in_arrays!(average_arrays::<S>, to, &second[y * second_stride..][..size.width]);
    }
}

/// A prediction that is a block of another picture as it is.
pub fn copy<S: Sample>(target: Target<'_, S>, size: BlockSize, first: &[S], first_stride: usize) {
    let Target { samples, stride, .. } = target;
    with_avx2!(copy_rows::<S: Sample>(
        samples: &mut [S],
        stride: usize,
        size: BlockSize,
        first: &[S],
        first_stride: usize,
    ));
}

#[inline(always)]
fn copy_arrays<'a, S: Sample, const LENGTH: usize>(to: &'a mut [S], from: &'a [S]) -> (&'a mut [S], &'a [S]) {
    let ((to, to_rest), (from, from_rest)) = (to.as_chunks_mut::<LENGTH>(), from.as_chunks::<LENGTH>());
    for (to, from) in to.iter_mut().zip(from) {
        *to = *from;
    }
    (to_rest, from_rest)
}

#[inline(always)]
fn copy_rows<S: Sample>(samples: &mut [S], stride: usize, size: BlockSize, first: &[S], first_stride: usize) {
    for y in 0..size.height {
        let to = &mut samples[y * stride..][..size.width];
        in_arrays!(copy_arrays::<S>, to, &first[y * first_stride..][..size.width]);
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
    #[cfg(target_arch = "x86_64")]
    if target.depth == u8::BITS
        && let (Some(samples), Some(first)) = (S::bytes_mut(target.samples), L::words(first))
        && crate::decoders::common::simd::has_avx2()
    {
        let shift = precision_shift(u8::BITS) + log2_denominator;
        let weighing = avx2::Weighing {
            factors: [weight.factor, 0],
            round: (1 << (shift - 1)) + weight.factor * PREDICTION_OFFSET,
            shift,
            offset: weight.offset,
        };
        // SAFETY: the processor was just asked for these features.
        return unsafe { avx2::store_weighted(samples, target.stride, size, [first; 2], weighing) };
    }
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
    #[cfg(target_arch = "x86_64")]
    if target.depth == u8::BITS
        && let (Some(samples), Some(first), Some(second)) =
            (S::bytes_mut(target.samples), L::words(first), L::words(second))
        && crate::decoders::common::simd::has_avx2()
    {
        let shift = precision_shift(u8::BITS) + log2_denominator;
        let [one, other] = weights;
        let weighing = avx2::Weighing {
            factors: [one.factor, other.factor],
            round: ((one.offset + other.offset + 1) << shift) + (one.factor + other.factor) * PREDICTION_OFFSET,
            shift: shift + 1,
            offset: 0,
        };
        // SAFETY: the processor was just asked for these features.
        return unsafe { avx2::store_weighted(samples, target.stride, size, [first, second], weighing) };
    }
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
    fn all_processors_get_the_same() {
        let mut state = 1_u32;
        let mut random = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            // the ends of the range as well
            [i16::MIN, i16::MAX, (state >> 16) as i16 / 2][(state >> 8) as usize % 3]
        };
        let [first, second] = [0; 2].map(|_| -> Vec<i16> { (0..4 * PREDICTION_STRIDE).map(|_| random()).collect() });
        for width in [2, 4, 6, 8, 12, 16, 24, 32, 48, 64] {
            let size = BlockSize { width, height: 4 };
            let weights = [(-3, 100), (127, -128)].map(|(factor, offset)| Weight { factor, offset });
            let weighted = Blend::Weighted(weights[1], 5);
            for blend in [Blend::One, Blend::Mean, weighted, Blend::WeightedPair(weights, 6)] {
                let mut results = [[7_u8; 4 * 70]; 2];
                let [expected, found] = results.each_mut().map(|samples| Target {
                    samples,
                    stride: 70,
                    depth: 8,
                });
                store(expected, size, &first, &second, blend);
                match blend {
                    Blend::One => store_one(found, size, &first),
                    Blend::Mean => store_mean(found, size, &first, &second),
                    Blend::Weighted(weight, bits) => store_weighted(found, size, &first, weight, bits),
                    Blend::WeightedPair(weights, bits) => {
                        store_weighted_pair(found, size, [&first, &second], weights, bits);
                    }
                }
                assert_eq!(results[0], results[1], "{width}");
            }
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
