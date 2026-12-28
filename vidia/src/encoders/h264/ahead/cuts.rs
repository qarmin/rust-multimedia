//! Whether two pictures show the same scene.

use super::{Ahead, HALF_MB, Scene, block};

/// Pictures of one scene had more than half of their detail in common with the one before, others less than a sixth.
const SAME_SCENE_SHARE: f32 = 0.3;
const SAMPLES: usize = HALF_MB * HALF_MB;

type Square = [[u8; HALF_MB]; HALF_MB];

fn square(plane: &[u8], stride: usize, (x, y): (usize, usize)) -> Square {
    let mut out = [[0; HALF_MB]; HALF_MB];
    for (to, from) in out.iter_mut().zip(block(plane, stride, x, y)) {
        to.copy_from_slice(&from[..HALF_MB]);
    }
    out
}

fn distance(a: &Square, b: &Square) -> u32 {
    let pairs = a.as_flattened().iter().zip(b.as_flattened());
    pairs.map(|(&a, &b)| u32::from(a.abs_diff(b))).sum()
}

/// The mean and the mean distance to it.
fn brightness_and_contrast(samples: &[u8]) -> (f32, f32) {
    let count = samples.len().max(1) as f32;
    let mean = samples.iter().map(|&sample| u64::from(sample)).sum::<u64>() as f32 / count;
    let nearest = mean.round() as u8;
    let distances: u64 = samples.iter().map(|&sample| u64::from(sample.abs_diff(nearest))).sum();
    (mean, distances as f32 / count)
}

/// The samples of the picture in half size with the brightness and the contrast of another one, as in a fade. `None` when next to nothing is
/// shown, of which nobody knows what it turns into.
fn faded(samples: &[u8], like: &[u8]) -> Option<Vec<u8>> {
    const MIN_CONTRAST: f32 = 1.0;
    let ((mean, contrast), (wanted, wanted_contrast)) =
        (brightness_and_contrast(samples), brightness_and_contrast(like));
    if contrast < MIN_CONTRAST {
        return None;
    }
    let gain = wanted_contrast / contrast;
    let table: [u8; 256] = std::array::from_fn(|value| ((value as f32 - mean) * gain + wanted).round() as u8);
    Some(samples.iter().map(|&sample| table[usize::from(sample)]).collect())
}

/// Whether hardly anything of a picture is found in another one, by the blocks of the pictures in half size.
pub(super) fn differ(own: &Scene, other: &Scene) -> bool {
    let Some(half) = faded(&other.half, &own.half) else {
        return false;
    };
    let other = Scene {
        half,
        picture: other.picture.clone(),
        reference: std::sync::OnceLock::new(),
        ..*other
    };
    let stride = own.mb_width * HALF_MB;
    let (mut new, mut all) = (0, 0);
    for (index, vector) in Ahead::vectors(own, &other).into_iter().enumerate() {
        let place = (index % own.mb_width, index / own.mb_width);
        let samples = square(&own.half, stride, (place.0 * HALF_MB, place.1 * HALF_MB));
        let sum: usize = samples.as_flattened().iter().map(|&sample| usize::from(sample)).sum();
        let mean = ((sum + SAMPLES / 2) / SAMPLES) as u8;
        let detail = distance(&samples, &[[mean; HALF_MB]; HALF_MB]);
        let left = own
            .moved(place, vector)
            .map_or(detail, |at| distance(&samples, &square(&other.half, stride, at)));
        new += u64::from(left.min(detail));
        all += u64::from(detail);
    }
    new as f32 > (1.0 - SAME_SCENE_SHARE) * all as f32
}
