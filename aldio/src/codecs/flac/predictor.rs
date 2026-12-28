//! Adds the prediction to the errors that stand in its place. Every function gets a whole channel, whose first samples are already right.

use core::num::Wrapping;

use super::subframe::Word;

/// Longest predictor of the format.
const MAX_ORDER: usize = 32;

/// Prediction by a polynomial through the last `order` samples.
pub(super) fn add_fixed<T: Word>(order: usize, samples: &mut [T]) {
    // Only wrong samples of damaged frames can overflow.
    let [three, four, six] = [3, 4, 6].map(Wrapping);
    match order {
        0 => {}
        1 => add::<1, T>(samples, |[a]| a),
        2 => add::<2, T>(samples, |before| {
            let [b, a] = before.map(Wrapping);
            (a + a - b).0
        }),
        3 => add::<3, T>(samples, |before| {
            let [c, b, a] = before.map(Wrapping);
            (three * (a - b) + c).0
        }),
        _ => add::<4, T>(samples, |before| {
            let [d, c, b, a] = before.map(Wrapping);
            (four * (a + c) - six * b - d).0
        }),
    }
}

/// Prediction by the weighted sum of earlier samples, the first coefficient belongs to the latest one.
pub(super) fn add_lpc<T: Word>(coefficients: &[i32], shift: u32, samples: &mut [T]) {
    macro_rules! by_length {
        ($($len:literal)*) => {
            match coefficients.len() {
                $(..=$len => add_padded_lpc::<$len, T>(coefficients, shift, samples),)*
                _ => {}
            }
        };
    }
    by_length!(1 2 3 4 5 6 7 8 9 10 11 12 16 20 24 28 32);
}

/// Like [`add_lpc`] with coefficients that are filled up with zeros to the length `N`.
fn add_padded_lpc<const N: usize, T: Word>(coefficients: &[i32], shift: u32, samples: &mut [T]) {
    let order = coefficients.len();
    let mut weights = [0; N];
    weights
        .iter_mut()
        .rev()
        .zip(coefficients)
        .for_each(|(weight, &coefficient)| *weight = i64::from(coefficient));

    // The first samples have fewer than `N` before them, zeros take their place.
    let mut start = [T::default(); 2 * MAX_ORDER];
    let padding = N - order;
    let len = N.min(samples.len());
    let copied = start.iter_mut().skip(padding).zip(&*samples).take(len);
    copied.for_each(|(to, &from)| *to = from);
    let predict = |before: [i64; N]| {
        let products = before.iter().zip(&weights);
        products.fold(0_i64, |sum, (&sample, &weight)| {
            sum.wrapping_add(sample.wrapping_mul(weight))
        }) >> shift
    };
    if padding > 0 {
        add::<N, T>(start.get_mut(..padding + len).unwrap_or_default(), predict);
        let done = samples.iter_mut().zip(start.iter().skip(padding)).take(len);
        done.for_each(|(to, &from)| *to = from);
        // From here on every sample has enough others before it.
    }
    add::<N, T>(samples, predict);
}

/// Adds to every sample but the first `N` what `predict` makes of the `N` samples before it, the earliest first.
#[inline(always)]
fn add<const N: usize, T: Word>(samples: &mut [T], predict: impl Fn([i64; N]) -> i64) {
    for end in N..samples.len() {
        let (before, rest) = samples.split_at_mut(end);
        if let (Some(before), Some(sample)) = (before.last_chunk::<N>(), rest.first_mut()) {
            let prediction = predict(before.map(T::to_wide));
            *sample = T::from_wide(sample.to_wide().wrapping_add(prediction));
        }
    }
}
