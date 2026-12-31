//! Sizes that pictures without parameter sets may have.

use super::{
    probe::decode,
    settings::{MACROBLOCK, Settings},
    units::Picture,
};
use crate::decoders::common::guessing::COMMON_SIZES;

/// Taller pictures do not exist.
const MAX_ROWS: u32 = 512;

pub(super) fn is_common_width(columns: u32) -> bool {
    let is_side = |side: u32| side.div_ceil(MACROBLOCK) == columns;
    COMMON_SIZES
        .iter()
        .any(|&(width, height)| is_side(width) || is_side(height))
}

pub(super) fn rating_of_size(columns: u32, rows: u32) -> u32 {
    const UNCOMMON: u32 = 1000;
    let coded = |side: u32| side.div_ceil(MACROBLOCK);
    let is_size = |&(width, height): &(u32, u32)| {
        [(coded(width), coded(height)), (coded(height), coded(width))].contains(&(columns, rows))
    };
    // among the others those nearest to a usual shape
    let shape = (columns * 9).abs_diff(rows * 16) / (columns + rows);
    COMMON_SIZES
        .iter()
        .position(is_size)
        .map_or(UNCOMMON + shape, |place| place as u32)
}

/// Between a picture that is too low, where the data does not end, and one that is too tall lies the right one.
pub(super) fn with_height(settings: &Settings, key: &Picture<'_>) -> Option<u32> {
    let unit = settings.unit_rows();
    let of_rows = |units: u32| settings.with_size(settings.columns, units * unit);
    let (mut low, mut high) = (0, MAX_ROWS / unit);
    if !decode(&of_rows(high), &[key], true).lacks_macroblocks() {
        return None;
    }
    while high - low > 1 {
        let middle = u32::midpoint(low, high);
        let outcome = decode(&of_rows(middle), &[key], true);
        if outcome.is_good() {
            return Some(middle * unit);
        }
        *(if outcome.lacks_macroblocks() {
            &mut high
        } else {
            &mut low
        }) = middle;
    }
    None
}
