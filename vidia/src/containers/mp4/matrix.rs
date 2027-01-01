//! How players turn a picture.

use super::assembly::put;
use crate::media::{Orientation, Rotation};

/// Of numbers with sixteen binary places.
pub(super) const ONE: u32 = 1 << 16;

/// The matrix of ISO/IEC 14496-12 section 6.2.2.
pub(super) fn matrix(orientation: Orientation) -> [u32; 9] {
    const LAST: u32 = 1 << 30;
    const MINUS: u32 = ONE.wrapping_neg();
    let (a, b, c, d) = match orientation.rotation {
        Rotation::None => (ONE, 0, 0, ONE),
        Rotation::Clockwise90 => (0, ONE, MINUS, 0),
        Rotation::Half => (MINUS, 0, 0, MINUS),
        Rotation::Clockwise270 => (0, MINUS, ONE, 0),
    };
    let (a, b) = if orientation.mirrored {
        (a.wrapping_neg(), b.wrapping_neg())
    } else {
        (a, b)
    };
    [a, b, 0, c, d, 0, 0, 0, LAST]
}

pub(super) fn put_all(out: &mut Vec<u8>, values: &[u32]) {
    for &value in values {
        put(out, value);
    }
}
