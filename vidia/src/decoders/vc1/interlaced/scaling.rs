//! Vectors into one field from those into the other: figures 119 and 127 of the standard.

use super::super::motion::Vector;

/// How vectors into one of the reference fields become vectors into the other.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Scaling {
    /// The one that is nearer gets its vectors by a factor alone.
    shorter: i32,
    /// Factors for the other one: next to zero and farther away.
    near: i32,
    far: i32,
    /// Where `far` begins and what is added there.
    zone: Vector,
    offset: Vector,
    /// The field of the same parity is the one that is nearer.
    is_same_nearer: bool,
}

const fn vector(x: i32, y: i32) -> Vector {
    Vector::new(x, y)
}

const fn scaling(shorter: i32, near: i32, far: i32, zone: Vector, offset: Vector) -> Scaling {
    Scaling {
        shorter,
        near,
        far,
        zone,
        offset,
        is_same_nearer: false,
    }
}

/// By the distance of the reference frame. The first field of a frame refers to both fields of another one.
const FIRST: [Scaling; 4] = [
    scaling(128, 512, 219, vector(32, 8), vector(37, 10)),
    scaling(192, 341, 236, vector(48, 12), vector(20, 5)),
    scaling(213, 307, 242, vector(53, 13), vector(14, 4)),
    scaling(224, 293, 245, vector(56, 14), vector(11, 3)),
];

/// The second one refers to the first one, and to the other of the same parity.
const SECOND: [Scaling; 4] = [
    scaling(128, 512, 219, vector(32, 8), vector(37, 10)),
    scaling(64, 1024, 204, vector(16, 4), vector(52, 13)),
    scaling(43, 1536, 200, vector(11, 3), vector(56, 14)),
    scaling(32, 2048, 198, vector(8, 2), vector(58, 15)),
];

/// The first field of a bidirectional picture into the future.
const FIRST_BACKWARD: [Scaling; 4] = [
    scaling(171, 384, 230, vector(43, 11), vector(26, 7)),
    scaling(205, 320, 239, vector(51, 13), vector(17, 4)),
    scaling(219, 299, 244, vector(55, 14), vector(12, 3)),
    scaling(228, 288, 246, vector(57, 14), vector(10, 3)),
];

impl Scaling {
    pub(super) fn new(is_second: bool, is_backward: bool, distance: u32) -> Self {
        let distance = (distance as usize).min(FIRST.len() - 1);
        match (is_second, is_backward) {
            (true, false) => SECOND[distance],
            (false, false) | (true, true) => FIRST[distance],
            (false, true) => Self {
                is_same_nearer: true,
                ..FIRST_BACKWARD[distance]
            },
        }
    }

    /// The vector into the other field. `limits` are those of the picture and `is_bottom_to_top` tells the way of the
    /// result.
    pub(super) fn convert(
        self,
        vector: Vector,
        into_opposite: bool,
        (limit_x, limit_y): (i32, i32),
        is_bottom_to_top: bool,
    ) -> Vector {
        const LARGEST: Vector = Vector::new(255, 63);
        if into_opposite != self.is_same_nearer {
            return vector.map(|value| (value * self.shorter) >> 8);
        }
        let convert = |value: i32, zone: i32, offset: i32, largest: i32| {
            if value.abs() > largest {
                value
            } else if value.abs() < zone {
                (value * self.near) >> 8
            } else {
                ((value * self.far) >> 8) + if value < 0 { -offset } else { offset }
            }
        };
        let shift = i32::from(is_bottom_to_top);
        let limit_y = limit_y / 2;
        Vector::new(
            convert(vector.x, self.zone.x, self.offset.x, LARGEST.x).clamp(-limit_x, limit_x - 1),
            convert(vector.y, self.zone.y, self.offset.y, LARGEST.y).clamp(shift - limit_y, limit_y - 1 + shift),
        )
    }
}
