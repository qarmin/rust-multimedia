//! Line spectral frequencies, which describe a filter by angles that may be mixed without making it unstable.

use super::tables::{BAND_LINES, BAND_LINES_FINE, HIGH_LINES, HIGH_LINES_FINE, LINES, LOW_LINES, LOW_LINES_FINE};
use crate::bits::BitReader;

const INDEX_BITS: u32 = 6;
const HALF: usize = 5;
/// Steps of the three tables. The encoder rounds them so too.
const STEPS: [f32; 3] = [0.0039062, 0.0019531, 0.00097656];
/// More than any filter has.
const MOST_LINES: usize = 10;

/// Of the low band.
pub(super) fn read_low(reader: &mut BitReader<'_>, is_fine: bool) -> [f32; 10] {
    let mut lines = core::array::from_fn(|index| 0.25 * index as f32 + 0.25);
    let [first, second, third] = STEPS;
    correct(reader, &mut lines, &LINES, first);
    let (low, high) = lines.split_at_mut(HALF);
    correct(reader, low, &LOW_LINES, second);
    if is_fine {
        correct(reader, low, &LOW_LINES_FINE, third);
    }
    correct(reader, high, &HIGH_LINES, second);
    if is_fine {
        correct(reader, high, &HIGH_LINES_FINE, third);
    }
    lines
}

/// Of a band above it.
pub(super) fn read_high(reader: &mut BitReader<'_>) -> [f32; 8] {
    let mut lines = core::array::from_fn(|index| 0.3125 * index as f32 + 0.75);
    let [first, second, _] = STEPS;
    correct(reader, &mut lines, &BAND_LINES, first);
    correct(reader, &mut lines, &BAND_LINES_FINE, second);
    lines
}

fn correct(reader: &mut BitReader<'_>, lines: &mut [f32], table: &[i8], step: f32) {
    let row = reader.bits(INDEX_BITS) as usize * lines.len();
    for (line, &value) in lines.iter_mut().zip(table.iter().skip(row)) {
        *line += step * f32::from(value);
    }
}

/// The lines of a subframe between those of two frames, at least `margin` apart.
pub(super) fn between<const N: usize>(old: &[f32; N], new: &[f32; N], share: f32, margin: f32) -> [f32; N] {
    let mut lines: [f32; N] = core::array::from_fn(|index| {
        let of = |lines: &[f32; N]| lines.get(index).copied().unwrap_or(0.0);
        (1.0 - share) * of(old) + share * of(new)
    });
    if let Some(first) = lines.first_mut() {
        *first = first.max(margin);
    }
    if let Some(last) = lines.last_mut() {
        *last = last.min(core::f32::consts::PI - margin);
    }
    let mut below = lines.first().copied().unwrap_or(0.0);
    for index in 1..N - 1 {
        let above = lines.get(index + 1).copied().unwrap_or(0.0) - margin;
        if let Some(line) = lines.get_mut(index) {
            *line = line.max(below + margin);
            if *line > above {
                *line = f32::midpoint(*line, above);
            }
            below = *line;
        }
    }
    lines
}

/// The filter that belongs to the lines, without its first coefficient, which is 1.
pub(super) fn to_filter<const N: usize>(lines: &[f32; N]) -> [f32; N] {
    // The even lines are the zeros of a symmetric polynomial, the odd ones those of an antisymmetric one, and the filter is their mean.
    let mut sums = [0.0; MOST_LINES + 2];
    let mut differences = sums;
    for polynomial in [&mut sums, &mut differences] {
        if let Some(first) = polynomial.first_mut() {
            *first = 1.0;
        }
    }
    let multiply = |polynomial: &mut [f32; MOST_LINES + 2], line: f32| {
        let factor = -2.0 * cosine(line);
        let (mut last, mut before) = (0.0, 0.0);
        for value in polynomial {
            let old = *value;
            *value = old + factor * last + before;
            before = last;
            last = old;
        }
    };
    for pair in lines.as_chunks::<2>().0 {
        multiply(&mut sums, pair[0]);
        multiply(&mut differences, pair[1]);
    }
    let sums = sums.array_windows().map(|[last, value]| value + last);
    let differences = differences.array_windows().map(|[last, value]| value - last);
    let mut both = sums
        .zip(differences)
        .map(|(sum, difference)| f32::midpoint(sum, difference));
    core::array::from_fn(|_| both.next().unwrap_or(0.0))
}

/// The approximation of the encoder, up to 0.00001 away from the cosine.
fn cosine(angle: f32) -> f32 {
    let near_zero = |angle: f32| {
        let square = angle * angle;
        0.999_993_3 + square * (-0.499_912_44 + square * (0.041_487_746 - 0.001_271_209_5 * square))
    };
    if angle < core::f32::consts::FRAC_PI_2 {
        near_zero(angle)
    } else {
        -near_zero(core::f32::consts::PI - angle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Response of a filter to its own inverse is a single pulse; here only that the polynomial has its zeros where the lines are.
    #[test]
    fn equal_distances_give_a_flat_filter() {
        let lines: [f32; 10] = std::array::from_fn(|index| (index + 1) as f32 * std::f32::consts::PI / 11.0);
        for value in to_filter(&lines) {
            assert!(value.abs() < 1e-3, "{value}");
        }
    }

    #[test]
    fn lines_keep_their_distance() {
        const MARGIN: f32 = 0.05;
        let close = [0.01, 0.5, 0.52, 0.9, 1.4, 1.41, 2.8, 3.13];
        let lines = between(&close, &close, 0.25, MARGIN);
        assert!(lines[0] >= MARGIN && lines[7] <= std::f32::consts::PI - MARGIN);
        assert!(
            lines
                .array_windows()
                .all(|[below, above]| above - below > 0.99 * MARGIN),
            "{lines:?}"
        );
    }
}
