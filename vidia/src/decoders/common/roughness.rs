//! How badly the blocks of decoded pictures fit together, which tells whether settings are right that change samples but not the way
//! they are read.

#![allow(
    clippy::indexing_slicing,
    reason = "places in planes follow from the size of the frame"
)]

use std::collections::BTreeMap;

use super::media::{Frame, Plane};

/// Differences between neighbours in a part of a plane, by where they are.
#[derive(Debug, Clone, Copy, Default)]
struct Differences {
    /// Across the edges of macroblocks.
    macroblocks: u32,
    /// Across the other edges of blocks.
    blocks: u32,
    inside: u32,
}

impl Differences {
    const fn add(&mut self, place: usize, macroblock: usize, difference: u32) {
        const BLOCK: usize = 4;
        let of_place = if place.is_multiple_of(macroblock) {
            &mut self.macroblocks
        } else if place.is_multiple_of(BLOCK) {
            &mut self.blocks
        } else {
            &mut self.inside
        };
        *of_place += difference;
    }

    /// How rough the edges of macroblocks are relative to everything in them.
    fn of_luma(self, bit_depth: u8) -> f64 {
        /// So that flat parts count as good.
        const FLAT: u32 = 8;
        let flat = FLAT << bit_depth.saturating_sub(8);
        (f64::from(self.macroblocks + flat) / f64::from(self.blocks + self.inside + flat)).ln()
    }

    /// By how much more the edges of all blocks are rough than the inside, where there are three times as many neighbours.
    fn of_chroma(self) -> f64 {
        f64::from(self.macroblocks + self.blocks) - f64::from(self.inside) / 3.0
    }
}

/// The differences in all whole parts of a plane.
fn differences(plane: &Plane, width: usize, [across, down]: [usize; 2]) -> Vec<Differences> {
    const PART: usize = 16;
    let samples: Vec<u16> = match plane {
        Plane::U8(samples) => samples.iter().map(|&sample| sample.into()).collect(),
        Plane::U16(samples) => samples.clone(),
    };
    let columns = width / PART;
    let mut found = Vec::new();
    let mut above: Option<&[u16]> = None;
    let mut parts = vec![Differences::default(); columns];
    for (y, row) in samples.chunks_exact(width).enumerate() {
        for (column, part) in parts.iter_mut().enumerate() {
            let first = column * PART;
            for x in first..first + PART {
                if let Some(left) = x.checked_sub(1) {
                    part.add(x, across, row[x].abs_diff(row[left]).into());
                }
                if let Some(above) = above {
                    part.add(y, down, row[x].abs_diff(above[x]).into());
                }
            }
        }
        above = Some(row);
        if y % PART == PART - 1 {
            found.append(&mut parts);
            parts.resize(columns, Differences::default());
        }
    }
    found
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Component {
    Luma,
    Chroma,
}

/// How badly the blocks of a picture fit together, by its parts.
pub fn roughness(frame: &Frame, component: Component) -> Vec<f64> {
    const MACROBLOCK: usize = 16;
    if component == Component::Luma {
        let parts = differences(&frame.planes[0], frame.width as usize, [MACROBLOCK; 2]);
        return parts.into_iter().map(|part| part.of_luma(frame.bit_depth)).collect();
    }
    let (width, height) = frame.chroma.plane_size(frame.width, frame.height);
    let side = |chroma: u32, luma: u32| if chroma < luma { MACROBLOCK / 2 } else { MACROBLOCK };
    let sides = [side(width, frame.width), side(height, frame.height)];
    let planes = frame.planes.iter().skip(1);
    let parts = planes.flat_map(|plane| differences(plane, width as usize, sides));
    parts.map(Differences::of_chroma).collect()
}

/// Of the samples of luma, those that are black or white as far as is possible.
pub fn share_cut_off(frame: &Frame) -> f64 {
    fn share<S: Copy + Into<u32>>(samples: &[S], highest: u32) -> f64 {
        let is_cut_off = |sample: &&S| {
            let sample: u32 = (**sample).into();
            sample == 0 || sample == highest
        };
        samples.iter().filter(is_cut_off).count() as f64 / samples.len().max(1) as f64
    }
    let highest = (1 << frame.bit_depth) - 1;
    match &frame.planes[0] {
        Plane::U8(samples) => share(samples, highest),
        Plane::U16(samples) => share(samples, highest),
    }
}

pub fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len().max(1) as f64
}

/// How many standard errors the mean of the differences is above zero. Parts that are the same say nothing.
pub fn significance(differences: impl Iterator<Item = f64>) -> f64 {
    let differences: Vec<_> = differences.filter(|difference| *difference != 0.0).collect();
    let count = differences.len() as f64;
    if count < 2.0 {
        return 0.0;
    }
    let mean = mean(&differences);
    let variance = differences
        .iter()
        .map(|difference| (difference - mean).powi(2))
        .sum::<f64>()
        / (count - 1.0);
    let error = (variance / count).sqrt();
    if error > 0.0 { mean / error } else { 0.0 }
}

/// How much each value stands out from its neighbours, in units of what the others do by chance.
pub fn bends(rates: &[(i32, Vec<f64>)]) -> BTreeMap<i32, f64> {
    /// No single measure may outweigh all the others.
    const HIGHEST: f64 = 12.0;
    /// Of a normal distribution, between the median of the distances and the standard deviation.
    const DEVIATIONS: f64 = 1.48;
    let mut found: BTreeMap<_, _> = rates
        .windows(3)
        .map(|rates| {
            let [(_, below), (value, of), (_, above)] = rates else {
                unreachable!("windows of three have three elements")
            };
            let bend = below
                .iter()
                .zip(above)
                .zip(of)
                .map(|((below, above), of)| f64::midpoint(*below, *above) - of);
            (*value, significance(bend))
        })
        .collect();
    let mut sizes: Vec<_> = found.values().map(|bend| bend.abs()).collect();
    sizes.sort_by(f64::total_cmp);
    let usual = 1.0 + DEVIATIONS * sizes.get(sizes.len() / 2).copied().unwrap_or(0.0);
    for bend in found.values_mut() {
        *bend = (*bend / usual).min(HIGHEST);
    }
    found
}

pub fn expected(usual: &[(i32, f64)], value: i32) -> f64 {
    usual
        .iter()
        .find(|&&(number, _)| number == value)
        .map_or(0.0, |&(_, advantage)| advantage)
}

pub fn best(rated: impl Iterator<Item = (i32, f64)>) -> Option<i32> {
    rated.max_by(|a, b| a.1.total_cmp(&b.1)).map(|(value, _)| value)
}

/// How far a plane of two pictures of the same format is from each other, by its parts and on a scale of logarithms.
pub fn distances(first: &Frame, second: &Frame, plane: usize) -> Vec<f64> {
    const PART: usize = 16;
    let format = |frame: &Frame| (frame.width, frame.height, frame.chroma, frame.bit_depth);
    if format(first) != format(second) {
        return Vec::new();
    }
    let width = if plane == 0 {
        first.width
    } else {
        first.chroma.plane_size(first.width, first.height).0
    };
    match (&first.planes[plane], &second.planes[plane]) {
        (Plane::U8(first), Plane::U8(second)) => distances_of(first, second, width as usize, PART),
        (Plane::U16(first), Plane::U16(second)) => distances_of(first, second, width as usize, PART),
        _ => Vec::new(),
    }
}

fn distances_of<T: Copy + Into<u32>>(first: &[T], second: &[T], width: usize, part: usize) -> Vec<f64> {
    let line = width * part;
    if width < part || first.len() != second.len() {
        return Vec::new();
    }
    let lines = first.chunks_exact(line).zip(second.chunks_exact(line));
    let of_line = |(first, second): (&[T], &[T])| {
        let mut sums = vec![0_u32; width / part];
        for (first, second) in first.chunks_exact(width).zip(second.chunks_exact(width)) {
            let parts = first.chunks_exact(part).zip(second.chunks_exact(part));
            for (sum, (first, second)) in sums.iter_mut().zip(parts) {
                let pairs = first.iter().zip(second);
                *sum += pairs.map(|(&a, &b)| a.into().abs_diff(b.into())).sum::<u32>();
            }
        }
        sums.into_iter().map(|sum| f64::from(sum).ln_1p())
    };
    lines.flat_map(of_line).collect()
}
