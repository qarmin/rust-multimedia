//! The adaptive linear prediction.

use crate::simd;

/// Keeps the low bits of a number, the highest of them as its sign.
#[inline(always)]
const fn wrapped(value: i32, bits: u32) -> i32 {
    let shift = i32::BITS.saturating_sub(bits);
    value << shift >> shift
}

/// Turns differences of neighbours into samples.
#[inline(always)]
pub(super) fn sum_up(samples: &mut [i32], bits: u32) {
    let mut last = 0_i32;
    for sample in samples {
        last = wrapped(sample.wrapping_add(last), bits);
        *sample = last;
    }
}

/// Turns errors of the prediction into samples. The factors belong to the samples before, the newest one first, and follow the signs of the errors.
pub(super) fn run(samples: &mut [i32], factors: &mut [i16], shift: u32, bits: u32) {
    simd::dispatch!(
        predict,
        (samples: &mut [i32], factors: &mut [i16], shift: u32, bits: u32)
    );
}

#[inline(always)]
fn predict(samples: &mut [i32], factors: &mut [i16], shift: u32, bits: u32) {
    /// Number of factors that stands for differences of neighbours.
    const DIFFERENCES: usize = 31;
    let count = factors.len();
    if count == 0 {
        return;
    }
    if count == DIFFERENCES {
        return sum_up(samples, bits);
    }
    let start = samples.len().min(count + 1);
    sum_up(samples.get_mut(..start).unwrap_or_default(), bits);
    let prediction = Prediction { shift, bits };
    // The numbers of factors that encoders use, for each of which the compiler unrolls the loops.
    match count {
        4 => prediction.run::<4>(samples, factors),
        5 => prediction.run::<5>(samples, factors),
        6 => prediction.run::<6>(samples, factors),
        8 => prediction.run::<8>(samples, factors),
        _ => prediction.run_any(samples, factors),
    }
}

#[derive(Debug, Clone, Copy)]
struct Prediction {
    shift: u32,
    bits: u32,
}

impl Prediction {
    #[inline(always)]
    fn run<const N: usize>(self, samples: &mut [i32], factors: &mut [i16]) {
        let Some(factors) = factors.first_chunk_mut::<N>() else {
            return;
        };
        // In the order of the samples, on the stack.
        let mut ordered = *factors;
        ordered.reverse();
        for index in N + 1..samples.len() {
            let (before, rest) = samples.split_at_mut(index);
            if let (Some((&mut base, before)), Some(sample)) = (
                before.get_mut(index - N - 1..).and_then(<[i32]>::split_first_mut),
                rest.first_mut(),
            ) && let Some(before) = before.first_chunk::<N>()
            {
                *sample = self.next(base, before, &mut ordered, *sample);
            }
        }
        ordered.reverse();
        *factors = ordered;
    }

    #[inline(always)]
    fn run_any(self, samples: &mut [i32], factors: &mut [i16]) {
        let count = factors.len();
        factors.reverse();
        for index in count + 1..samples.len() {
            let (before, rest) = samples.split_at_mut(index);
            if let (Some((&mut base, before)), Some(sample)) = (
                before.get_mut(index - count - 1..).and_then(<[i32]>::split_first_mut),
                rest.first_mut(),
            ) {
                *sample = self.next(base, before, factors, *sample);
            }
        }
        factors.reverse();
    }

    /// The sample that follows `before`; `factors` in the order of these samples.
    #[inline(always)]
    fn next(self, base: i32, before: &[i32], factors: &mut [i16], error: i32) -> i32 {
        let Self { shift, bits } = self;
        let half = if shift > 0 { 1_i64 << (shift - 1) } else { 0 };
        let products = factors.iter().zip(before);
        let sum: i64 = products
            .map(|(&factor, &value)| i64::from(factor) * i64::from(value.wrapping_sub(base)))
            .sum();
        let predicted = ((sum + half) >> shift) as i32;

        let mut left = i64::from(error).abs();
        let direction = error.signum();
        for ((weight, factor), &value) in (1_i64..).zip(factors).zip(before) {
            if left <= 0 {
                break;
            }
            let distance = base.wrapping_sub(value);
            let sign = distance.signum() * direction;
            *factor = factor.wrapping_sub(sign as i16);
            // Rounded down, which matters for falling errors.
            let step = (i64::from(distance) * i64::from(sign)) >> shift;
            left -= weight * (step * i64::from(direction)).abs();
        }
        wrapped(error.wrapping_add(base).wrapping_add(predicted), bits)
    }
}
