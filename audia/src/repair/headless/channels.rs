//! Tells how many channels take turns in a row of samples. With the right number each channel is predicted from the samples right in front of it by weights of its own, and more channels gain nothing.

use std::ops::RangeInclusive;

use crate::{control::Cancel, error::Result};

/// Samples of all channels from which the next one is predicted, two of each of eight channels.
const ORDER: usize = 16;
const ROWS: usize = ORDER + 1;
/// The samples of a channel times those in front of them; the last row belongs to the predicted ones. Only what is on and below the diagonal is filled.
type Sums = [[f64; ROWS]; ROWS];
/// Weights are found in one half of a window and tried in the other one, so more of them only win when they mean something.
const HALVES: usize = 2;
/// Keeps the equations solvable when samples repeat others.
const RIDGE: f64 = 1e-11;
/// Bits for each sample that one more channel has to save.
const LEAST_SAVED: f64 = 0.03;
/// The same for more than two channels, which few files have. With the right number they save much more.
const LEAST_SAVED_BY_MANY: f64 = 0.25;
/// Sound whose sample rate was changed in a cheap way also repeats itself after three or four samples.
const PATTERNS: RangeInclusive<u16> = 3..=4;
const LEAST_SAVED_BY_PATTERN: f64 = 0.5;

/// Which of the samples in front are looked at.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lags {
    All,
    /// Every second one, as if the others belonged to another channel.
    Even,
}

/// Each window has the number of its first sample.
pub(super) fn count(windows: &[(u64, Vec<f64>)], most: u16, cancel: &Cancel) -> Result<u16> {
    if is_pair(windows) {
        return Ok(2);
    }
    let bits_of = |channels, lags| bits_of(windows, channels, lags, cancel);
    let one = bits_of(1, Lags::All)?;
    let two = bits_of(2, Lags::All)?;
    // Two channels that have nothing in common look like one in which neighbours say nothing about each other, which no sound does.
    let is_one = two > one - LEAST_SAVED && bits_of(1, Lags::Even)? > one + LEAST_SAVED;
    let (few, least) = if is_one { (1, one) } else { (2, two) };
    let mut many = (few, f64::INFINITY);
    for channels in 3..=most {
        let bits = bits_of(channels, Lags::All)?;
        if bits < many.1 - LEAST_SAVED {
            many = (channels, bits);
        }
    }
    let least_saved = if PATTERNS.contains(&many.0) {
        LEAST_SAVED_BY_PATTERN
    } else {
        LEAST_SAVED_BY_MANY
    };
    Ok(if many.1 < least - least_saved { many.0 } else { few })
}

/// Whether two channels hold the same, which leaves nothing to predict.
fn is_pair(windows: &[(u64, Vec<f64>)]) -> bool {
    const LEAST_EQUAL: f64 = 0.98;
    const MOST_EQUAL_BY_CHANCE: f64 = 0.8;
    let mut equal = [0.0; 2];
    let mut all = [0.0; 2];
    for (first, window) in windows {
        for (index, [one, other]) in (*first..).zip(window.array_windows()) {
            let [even, odd] = &mut equal;
            let [all_even, all_odd] = &mut all;
            let (equal, all) = if index % 2 == 0 {
                (even, all_even)
            } else {
                (odd, all_odd)
            };
            *all += 1.0;
            *equal += f64::from(u8::from(one.to_bits() == other.to_bits()));
        }
    }
    let [even, odd] = equal;
    let [all_even, all_odd] = all;
    even > all_even * LEAST_EQUAL && odd < all_odd * MOST_EQUAL_BY_CHANCE
        || odd > all_odd * LEAST_EQUAL && even < all_even * MOST_EQUAL_BY_CHANCE
}

/// What the errors of the prediction need for each sample.
fn bits_of(windows: &[(u64, Vec<f64>)], channels: u16, lags: Lags, cancel: &Cancel) -> Result<f64> {
    let mut bits = 0.0;
    // How much smaller than the others the errors of each channel are, over all of the file, because in a single window that is chance.
    let mut shares = vec![0.0; usize::from(channels)];
    for (first, window) in windows {
        cancel.check()?;
        let errors = errors_of(*first, window, usize::from(channels), lags);
        let mean = errors.iter().sum::<f64>() / f64::from(channels);
        bits += 0.5 * mean.log2();
        for (share, error) in shares.iter_mut().zip(errors) {
            *share += (error / mean).log2();
        }
    }
    let count = windows.len().max(1) as f64;
    let shares: Vec<f64> = shares.iter().map(|share| share / count).collect();
    let mean = shares.iter().map(|share| share.exp2()).sum::<f64>() / f64::from(channels);
    let saved = 0.5 * (mean.log2() - shares.iter().sum::<f64>() / f64::from(channels));
    Ok(bits / count - saved)
}

/// The mean squared error of each channel in one window.
fn errors_of(first: u64, window: &[f64], channels: usize, lags: Lags) -> Vec<f64> {
    let mut sums = vec![[[[0.0; ROWS]; ROWS]; HALVES]; channels];
    let turn = (first % channels as u64) as usize;
    let samples = window.len().saturating_sub(ORDER).max(1);
    for (index, samples_in_front) in window.array_windows::<ROWS>().enumerate() {
        let channel = (index + ORDER + turn) % channels;
        let half = index * HALVES / samples;
        let Some(sums) = sums.get_mut(channel).and_then(|halves| halves.get_mut(half)) else {
            continue;
        };
        for (row, (sums, a)) in sums.iter_mut().zip(samples_in_front).enumerate() {
            for (sum, b) in sums.iter_mut().zip(samples_in_front).take(row + 1) {
                *sum += a * b;
            }
        }
    }
    let size = window.iter().map(|value| value * value).sum::<f64>();
    let least = (size / samples as f64 * RIDGE).max(f64::MIN_POSITIVE);
    let of_channel = samples as f64 / channels as f64;
    sums.iter()
        .map(|[one, other]| {
            let error = error_with(&weights(one, size * RIDGE, lags), other)
                + error_with(&weights(other, size * RIDGE, lags), one);
            error / of_channel + least
        })
        .collect()
}

/// The best weights for the samples in front, by Cholesky decomposition.
fn weights(sums: &Sums, ridge: f64, lags: Lags) -> [f64; ORDER] {
    let is_used = |row: usize| lags == Lags::All || (ORDER - row).is_multiple_of(2);
    let at = |matrix: &Sums, row: usize, column: usize| {
        matrix
            .get(row)
            .and_then(|row| row.get(column))
            .copied()
            .unwrap_or_default()
    };
    let mut lower: Sums = [[0.0; ROWS]; ROWS];
    for row in 0..ROWS {
        for column in 0..=row.min(ORDER - 1) {
            let known: f64 = (0..column)
                .map(|index| at(&lower, row, index) * at(&lower, column, index))
                .sum();
            let left = at(sums, row, column) - known;
            let value = if !is_used(row) || !is_used(column) {
                f64::from(u8::from(row == column))
            } else if row == column {
                (left + ridge).max(f64::MIN_POSITIVE).sqrt()
            } else {
                left / at(&lower, column, column)
            };
            if let Some(place) = lower.get_mut(row).and_then(|row| row.get_mut(column)) {
                *place = value;
            }
        }
    }
    let mut weights = [0.0; ORDER];
    for row in (0..ORDER).rev() {
        let known: f64 = (row + 1..ORDER)
            .map(|index| at(&lower, index, row) * weights.get(index).copied().unwrap_or_default())
            .sum();
        if let Some(weight) = weights.get_mut(row).filter(|_| is_used(row)) {
            *weight = (at(&lower, ORDER, row) - known) / at(&lower, row, row);
        }
    }
    weights
}

/// The sum of the squared errors with these weights.
fn error_with(weights: &[f64; ORDER], sums: &Sums) -> f64 {
    let factors = || weights.iter().map(|weight| -weight).chain([1.0]);
    let mut all = 0.0;
    for (row, (sums, a)) in sums.iter().zip(factors()).enumerate() {
        for (column, (sum, b)) in sums.iter().zip(factors()).take(row + 1).enumerate() {
            all += sum * a * b * if row == column { 1.0 } else { 2.0 };
        }
    }
    all.max(0.0)
}
