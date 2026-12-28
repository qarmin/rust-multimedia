//! The range of vectors and their coding.

pub use crate::encoders::common::blocks::Reach;
use crate::encoders::{
    common::blocks::{Area, BitWriter, Vector, wrapped},
    mpeg2::{tables::VECTOR_CODES, vlc::put_code},
};

/// Half samples that the vectors of the range code 0 would reach; every code doubles them.
const UNIT: i32 = 8;
/// The largest code that vertical vectors may have in all levels.
const LARGEST_RANGE: u32 = 5;
const SMALLEST_RANGE: u32 = 1;

const fn limit(range: u32) -> i32 {
    UNIT << range
}

/// Vectors must lead to samples of the picture, as the standard demands.
pub const fn reach() -> Reach {
    Reach {
        limit: limit(LARGEST_RANGE),
        area: Area::Inside,
    }
}

/// The smallest code of a range that holds a part of all vectors.
pub fn range_of(vectors: &[Vector], axis: usize) -> u32 {
    let holds = |range: &u32| {
        let limit = limit(*range);
        vectors.iter().all(|vector| (-limit..limit).contains(&vector[axis]))
    };
    (SMALLEST_RANGE..LARGEST_RANGE).find(holds).unwrap_or(LARGEST_RANGE)
}

pub fn put_vector(out: &mut BitWriter, vector: Vector, predictor: Vector, ranges: [u32; 2]) {
    for (axis, range) in ranges.into_iter().enumerate() {
        let difference = wrapped(vector[axis] - predictor[axis], limit(range));
        if difference == 0 {
            put_code(out, &VECTOR_CODES, 0);
            continue;
        }
        let rest_bits = range - 1;
        let offset = difference.abs() - 1;
        let code = (offset >> rest_bits) + 1;
        put_code(out, &VECTOR_CODES, (code * difference.signum()) as i8);
        out.put((offset & ((1 << rest_bits) - 1)) as u32, rest_bits);
    }
}
