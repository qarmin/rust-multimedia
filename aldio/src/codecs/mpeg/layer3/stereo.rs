//! Joint stereo: middle and side, and bands of which only one channel and a position is coded.

#![expect(clippy::indexing_slicing, reason = "all indexes are those of arrays of fixed size")]

use core::f32::consts::FRAC_1_SQRT_2;

use super::{
    bands::{Layout, WINDOWS},
    scale::NO_POSITION,
    spectrum::Spectrum,
};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

/// Positions of MPEG 1 are the angles `position * pi / 12`; the parts of left and right.
const PARTS: [(f32, f32); 7] = [
    (0.0, 1.0),
    (0.211_324_87, 0.788_675_1),
    (0.366_025_4, 0.633_974_6),
    (0.5, 0.5),
    (0.633_974_6, 0.366_025_4),
    (0.788_675_1, 0.211_324_87),
    (1.0, 0.0),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Positions {
    Mpeg1,
    /// `has_large_steps`: the position counts in steps of 3 dB instead of 1.5 dB.
    Mpeg2 {
        has_large_steps: bool,
    },
}

impl Positions {
    fn parts(self, position: u8) -> Option<(f32, f32)> {
        match self {
            Self::Mpeg1 => PARTS.get(usize::from(position)).copied(),
            Self::Mpeg2 { .. } if position == NO_POSITION => None,
            Self::Mpeg2 { has_large_steps } => {
                let steps = i32::from(position.div_ceil(2));
                let step = if has_large_steps { 0.5_f32 } else { 0.25 };
                let lowered = (-step * steps as f32).exp2();
                Some(if position % 2 == 1 {
                    (lowered, 1.0)
                } else {
                    (1.0, lowered)
                })
            }
        }
    }

    /// Of the last band, which has no scalefactor, when the band in front of it is coded for both channels.
    const fn default(self) -> u8 {
        match self {
            Self::Mpeg1 => 3,
            Self::Mpeg2 { .. } => 0,
        }
    }
}

pub(super) fn middle_and_side(left: &mut [f32], right: &mut [f32]) {
    for (left, right) in left.iter_mut().zip(right) {
        let (middle, side) = (*left, *right);
        *left = (middle + side) * FRAC_1_SQRT_2;
        *right = (middle - side) * FRAC_1_SQRT_2;
    }
}

/// Splits the bands above the last one that the right channel holds; the ones below may be middle and side.
pub(super) fn intensity(
    [left, right]: &mut [Spectrum; 2],
    layout: &Layout,
    mut bands: [u8; super::bands::MAX_BANDS],
    positions: Positions,
    has_middle_and_side: bool,
) {
    let widths = layout.widths();
    let windows = if layout.long == widths.len() { 1 } else { WINDOWS };
    let first_bands = first_shared_bands(right, layout);
    for window in 0..windows {
        let last = widths.len() - windows + window;
        let previous = last - windows;
        bands[last] = if first_bands[window] > previous {
            positions.default()
        } else {
            bands[previous]
        };
    }
    let mut start = 0;
    for (band, &width) in widths.iter().enumerate() {
        let lines = start..start + usize::from(width);
        start = lines.end;
        let (left, right) = (&mut left[lines.clone()], &mut right[lines]);
        let window = if band < layout.long {
            0
        } else {
            (band - layout.long) % WINDOWS
        };
        let is_shared = band >= first_bands[window];
        if let Some((left_part, right_part)) = positions.parts(bands[band]).filter(|_| is_shared) {
            for (left, right) in left.iter_mut().zip(right) {
                *right = *left * right_part;
                *left *= left_part;
            }
        } else if has_middle_and_side {
            middle_and_side(left, right);
        }
    }
}

/// The band behind the last one with sound in the right channel, for each window of short blocks. Long bands of a mixed granule are only shared when no short one holds sound.
fn first_shared_bands(right: &Spectrum, layout: &Layout) -> [usize; WINDOWS] {
    let mut first = [0; WINDOWS];
    let mut start = 0;
    for (band, &width) in layout.widths().iter().enumerate() {
        let lines = start..start + usize::from(width);
        start = lines.end;
        if right[lines].iter().any(|&value| value != 0.0) {
            let window = if band < layout.long {
                0
            } else {
                (band - layout.long) % WINDOWS
            };
            first[window] = band + 1;
        }
    }
    if layout.long > 0 {
        first = [first.into_iter().max().unwrap_or(0); WINDOWS];
    }
    first
}
