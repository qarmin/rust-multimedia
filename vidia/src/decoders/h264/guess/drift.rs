//! How far the pictures of a group have drifted away from what was filmed until the next key picture, which stands next to the last
//! of them. With settings that change samples a wrong one adds an error to every picture that is predicted from another.

use super::{
    samples::{Edges, decode},
    settings::{MACROBLOCK, Settings},
    units::Picture,
};
use crate::decoders::common::roughness::distances;

const MOST_GROUPS: usize = 12;

/// Pictures from one key picture to the next one, with both, as many as have about so many samples, one at least when there is any.
pub(super) fn groups<'a>(all: &'a [Picture<'a>], settings: &Settings, samples: u32) -> Vec<Vec<&'a Picture<'a>>> {
    /// A single group may be longer.
    const LONGEST: usize = 5;
    let most = (samples / (settings.columns * settings.rows * MACROBLOCK * MACROBLOCK).max(1)) as usize;
    let starts = all.iter().enumerate().filter(|(_, picture)| picture.is_start);
    let starts: Vec<_> = starts.map(|(place, _)| place).collect();
    let groups = starts.windows(2).filter_map(|places| all.get(places[0]..=places[1]));
    // key pictures alone do not drift
    let mut groups: Vec<_> = groups
        .filter(|group| (3..=most * LONGEST).contains(&group.len()))
        .take(MOST_GROUPS)
        .collect();
    let mut count = 0;
    let affordable = groups.iter().take_while(|group| {
        count += group.len();
        count <= most
    });
    groups.truncate(affordable.count().max(1));
    groups.into_iter().map(|group| group.iter().collect()).collect()
}

/// Between the ends of groups and the key pictures behind them, by the parts of each plane.
pub(super) fn drift(settings: &Settings, groups: &[Vec<&Picture<'_>>]) -> [Vec<f64>; 3] {
    let mut drift = [const { Vec::new() }; 3];
    for group in groups {
        let mut last = [None, None];
        let mut count = 0;
        decode(settings, group, Edges::Smooth, |frame| {
            last.swap(0, 1);
            last[1] = Some(frame);
            count += 1;
        });
        // behind a fault the last ones are others
        if let ([Some(before), Some(key)], true) = (&last, count == group.len()) {
            for (plane, drift) in drift.iter_mut().enumerate() {
                drift.extend(distances(before, key, plane));
            }
        }
    }
    drift
}
