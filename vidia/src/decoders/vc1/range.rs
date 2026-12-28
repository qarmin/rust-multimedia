//! Changes of brightness and contrast that apply to whole pictures: sections 8.1.1.4, 8.3.8 and 6.2.15.

use super::picture::Intensity;
use crate::decoders::common::blocks::picture::Plane;

type Map = [u8; 256];

const MIDDLE: i32 = 128;

fn map(change: impl Fn(i32) -> i32) -> Map {
    std::array::from_fn(|value| change(value as i32).clamp(0, 255) as u8)
}

fn apply(plane: &mut Plane, map: &Map, first: usize, step: usize) {
    for line in plane
        .samples
        .chunks_exact_mut(plane.width.max(1))
        .skip(first)
        .step_by(step)
    {
        for sample in line {
            *sample = map[usize::from(*sample)];
        }
    }
}

/// Halves the range of samples or doubles it again.
pub(super) fn reduce(planes: &mut [Plane; 3], is_reduced: bool) {
    let map = map(|value| {
        if is_reduced {
            ((value - MIDDLE) >> 1) + MIDDLE
        } else {
            (value - MIDDLE) * 2 + MIDDLE
        }
    });
    for plane in planes {
        apply(plane, &map, 0, 1);
    }
}

/// Stretches the range of samples for display.
pub(super) fn stretch(plane: &mut Plane, factor: u8) {
    const WHOLE: i32 = 9;
    let map = map(|value| (((value - MIDDLE) * (i32::from(factor) + WHOLE) + 4) >> 3) + MIDDLE);
    apply(plane, &map, 0, 1);
}

/// Changes all lines, or those of one field.
pub(super) fn change_intensity(planes: &mut [Plane; 3], intensity: Intensity, (first, step): (usize, usize)) {
    const LAST_POSITIVE: i32 = 31;
    const ONE: i32 = 64;
    let Intensity { scale, shift } = intensity;
    let (scale, shift) = if scale == 0 {
        (
            -ONE,
            255 * ONE - shift * 2 * ONE + if shift > LAST_POSITIVE { 2 * ONE * ONE } else { 0 },
        )
    } else {
        (
            scale + ONE / 2,
            shift * ONE - if shift > LAST_POSITIVE { ONE * ONE } else { 0 },
        )
    };
    let luma = map(|value| (scale * value + shift + ONE / 2) >> 6);
    let chroma = map(|value| (scale * (value - MIDDLE) + MIDDLE * ONE + ONE / 2) >> 6);
    for (plane, map) in planes.iter_mut().zip([&luma, &chroma, &chroma]) {
        apply(plane, map, first, step);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_intensity() {
        let mut planes = [Plane::new(16, 16), Plane::new(8, 8), Plane::new(8, 8)];
        planes[0].samples[3] = 77;
        let before = planes[0].samples.clone();
        change_intensity(&mut planes, Intensity { scale: 32, shift: 0 }, (0, 1));
        assert_eq!(planes[0].samples, before);
        change_intensity(&mut planes, Intensity { scale: 32, shift: 2 }, (0, 2));
        assert_eq!((planes[0].samples[3], planes[0].samples[16]), (79, 0));
    }
}
