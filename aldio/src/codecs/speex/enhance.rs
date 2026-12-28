//! The enhancer of libspeex: a comb filter that lowers the noise between the harmonics of the voice.

use super::{
    filter::level,
    narrow::{EXCITATION, SUBFRAME},
    tables::SHIFTS,
};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

/// Two subframes are filtered at once.
pub(super) const SPAN: usize = 2 * SUBFRAME;
/// Longer distances are doubled to look further back, shorter ones are looked for ahead.
const LONG_PITCH: isize = 40;
/// Distances around the pitch that are tried.
const TRIES: usize = 7;
const CENTER: usize = TRIES / 2;
const TAPS: usize = 7;

fn product(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

/// The sound about `distance` samples before the one at `place`, moved to where both fit best.
fn aligned(excitation: &[f32; EXCITATION], place: usize, distance: isize) -> [f32; SPAN] {
    const REACH: usize = CENTER + TAPS / 2;
    let around = place
        .checked_add_signed(-distance - REACH as isize)
        .and_then(|start| excitation.get(start..start + SPAN + 2 * REACH));
    let (Some(around), Some(sound)) = (around, excitation.get(place..place + SPAN)) else {
        return [0.0; SPAN];
    };
    let mut plain = [0.0; TRIES];
    for (value, near) in plain.iter_mut().zip(around.windows(SPAN).skip(TAPS / 2)) {
        *value = product(sound, near);
    }
    let (mut most, mut best_try, mut best_filter) = (f32::NEG_INFINITY, 0, None);
    let mut consider = |value: f32, number: usize, filter: Option<&'static [f32; TAPS]>| {
        if value > most {
            (most, best_try, best_filter) = (value, number, filter);
        }
    };
    for (number, &value) in plain.iter().enumerate() {
        consider(value, number, None);
    }
    for filter in &SHIFTS {
        for number in 0..TRIES {
            // Tap `tap` lies `tap - CENTER` samples behind, what is outside of the tries counts as nothing.
            let taps = filter.iter().enumerate();
            let value = taps
                .filter_map(|(tap, factor)| Some(factor * plain.get((number + tap).checked_sub(CENTER)?)?))
                .sum();
            consider(value, number, Some(filter));
        }
    }
    let near = around.windows(TAPS).skip(best_try);
    let mut found = near.map(|near| match best_filter {
        Some(filter) => product(near, filter),
        None => near.get(CENTER).copied().unwrap_or(0.0),
    });
    core::array::from_fn(|_| found.next().unwrap_or(0.0))
}

/// The filtered sound of two subframes that begin at `place`.
pub(super) fn enhance(excitation: &[f32; EXCITATION], place: usize, pitch: usize, strength: f32) -> [f32; SPAN] {
    let mut sound = [0.0; SPAN];
    for (sample, value) in sound.iter_mut().zip(excitation.iter().skip(place)) {
        *sample = *value;
    }
    let pitch = pitch.cast_signed();
    let is_long = pitch > LONG_PITCH;
    let (second, shares) = if is_long {
        (2 * pitch, [0.7, 0.3])
    } else {
        (-pitch, [0.6, 0.6])
    };
    let magnitude = (1.0 + product(&sound, &sound)).sqrt();
    let least = 0.4 * strength + 0.07;
    let dependence = 0.5 + 1.72 * (least - 0.07);
    let mut enhanced = sound;
    for (distance, share) in [pitch, second].into_iter().zip(shares) {
        let other = aligned(excitation, place, distance);
        let other_magnitude = (1000.0 + product(&other, &other)).sqrt();
        let likeness = product(&other, &sound).max(0.0);
        let likeness = (likeness / magnitude / other_magnitude).min(1.0);
        let factor = least / (1.0 - dependence * likeness * likeness).max(least);
        let gain = share * factor * (magnitude / other_magnitude);
        for (sample, value) in enhanced.iter_mut().zip(other) {
            *sample += gain * value;
        }
    }
    let (new, old) = (level(&enhanced).max(1.0), level(&sound).max(1.0));
    enhanced.map(|sample| sample * (old.min(new) / new))
}
