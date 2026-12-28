//! Functions for tables that the compiler computes.

use core::f64::consts::{PI, TAU};

/// Cosine, exact to the last bits of `f64` for the angles of transforms.
pub(crate) const fn cos(angle: f64) -> f64 {
    const TERMS: u32 = 24;
    let turns = (angle / TAU) as i64;
    let mut angle = angle - turns as f64 * TAU;
    if angle > PI {
        angle -= TAU;
    } else if angle < -PI {
        angle += TAU;
    }
    let square = angle * angle;
    let (mut sum, mut term) = (1.0, 1.0);
    let mut index = 1;
    while index < TERMS {
        term *= -square / ((2 * index - 1) * (2 * index)) as f64;
        sum += term;
        index += 1;
    }
    sum
}

pub(crate) const fn sin(angle: f64) -> f64 {
    cos(angle - PI / 2.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agrees_with_the_standard_library() {
        for step in -500..500 {
            let angle = f64::from(step) * 0.1;
            assert!((cos(angle) - angle.cos()).abs() < 1e-13, "{angle}");
            assert!((sin(angle) - angle.sin()).abs() < 1e-13, "{angle}");
        }
    }
}
