//! Takes noise out of the pictures that others are predicted from before they are coded.

use std::{collections::VecDeque, sync::Arc};

use crate::encoders::{
    common::steady::{Neighbour, View, steadied},
    hevc::engine::{
        encoder::{Unit, UnitKind},
        picture::Planes,
        pixel::Pixel,
        plan::Source,
    },
};

/// Pictures that another one is averaged with.
const MOST_NEIGHBOURS: usize = 4;
/// Key pictures are averaged as if the step of the quantiser were so many times larger, as more depends on them.
const KEY_STRENGTH: f32 = 1.5;

fn views<S>([luma, cb, cr]: &Planes<S>, width: usize) -> [View<'_, S>; 3] {
    [(luma, width), (cb, width / 2), (cr, width / 2)].map(|(samples, stride)| View {
        samples,
        stride,
        width: stride,
        height: samples.len() / stride,
    })
}

/// Averages the last picture of the unit `index` with those around it, unless that was done before. `step` is that of the quantiser for samples
/// of 8 bits. Units have to be handled in their order, so that no picture is averaged with one that was itself.
pub fn steady_unit<S: Pixel>(units: &mut VecDeque<Unit<S>>, index: usize, width: usize, step: f32, threads: usize) {
    let Some(unit) = units.get(index).filter(|unit| !unit.is_steady) else {
        return;
    };
    let Some((last, before)) = unit.sources.split_last() else {
        return;
    };
    let strength = if unit.kind == UnitKind::Key { KEY_STRENGTH } else { 1.0 };
    let later = units.iter().skip(index + 1).flat_map(|unit| &unit.sources);
    let mut around: Vec<&Source<S>> = before.iter().rev().take(MOST_NEIGHBOURS).collect();
    around.extend(later.take(MOST_NEIGHBOURS));
    around.sort_by_key(|source| source.display.abs_diff(last.display));
    around.truncate(MOST_NEIGHBOURS);
    let neighbours: Vec<_> = around
        .into_iter()
        .map(|source| Neighbour {
            planes: views(&source.planes, width),
            distance: source.display as i32 - last.display as i32,
        })
        .collect();
    let steadied = (!neighbours.is_empty()).then(|| {
        let step = step * strength * S::STEP as f32;
        Arc::new(steadied(views(&last.planes, width), &neighbours, step, threads))
    });
    let unit = &mut units[index];
    unit.is_steady = true;
    if let (Some(last), Some(planes)) = (unit.sources.last_mut(), steadied) {
        last.planes = planes;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 32;
    const STEP: f32 = 12.0;

    fn unit(kind: UnitKind, displays: std::ops::Range<usize>) -> Unit<u8> {
        let sources = displays.map(|display| {
            let sample = |index: usize| 100 + ((index * 7 + display * 5) % 11) as u8;
            let plane = |count: usize| (0..count).map(sample).collect();
            let planes = Arc::new([WIDTH * WIDTH, WIDTH * WIDTH / 4, WIDTH * WIDTH / 4].map(plane));
            Source { display, planes }
        });
        Unit {
            sources: sources.collect(),
            kind,
            is_steady: false,
        }
    }

    fn samples(units: &VecDeque<Unit<u8>>) -> Vec<Vec<u8>> {
        let sources = units.iter().flat_map(|unit| &unit.sources);
        sources.map(|source| source.planes.concat()).collect()
    }

    #[test]
    fn only_the_last_picture_of_a_unit_changes_and_only_once() {
        let mut units = VecDeque::from([
            unit(UnitKind::Key, 0..1),
            unit(UnitKind::Group, 1..5),
            unit(UnitKind::Rest, 5..7),
        ]);
        let before = samples(&units);
        for index in 0..units.len() {
            steady_unit(&mut units, index, WIDTH, STEP, 2);
        }
        let after = samples(&units);
        let changed: Vec<usize> = (0..before.len())
            .filter(|&index| before[index] != after[index])
            .collect();
        assert_eq!(changed, [0, 4, 6]);
        for index in 0..=units.len() {
            steady_unit(&mut units, index, WIDTH, STEP, 2);
        }
        assert_eq!(samples(&units), after);
    }

    #[test]
    fn a_picture_alone_stays_as_it_is() {
        let mut units = VecDeque::from([unit(UnitKind::Key, 0..1)]);
        let before = samples(&units);
        steady_unit(&mut units, 0, WIDTH, STEP, 1);
        assert_eq!(samples(&units), before);
    }
}
