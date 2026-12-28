//! The prediction, the range and the coding of vectors.

use crate::encoders::{
    common::blocks::{Area, BitWriter, LUMA_BLOCKS, Reach, Vector, wrapped},
    mpeg4::{tables::VECTOR_DIFFERENCES, vlc::put_code},
};

/// Vectors of the quarters of a macroblock.
pub type Quarters = [Vector; LUMA_BLOCKS];

/// The macroblocks around one that are in the picture.
pub struct Neighbours {
    pub left: Option<Quarters>,
    pub above: Option<Quarters>,
    pub above_right: Option<Quarters>,
}

const fn median(a: i32, b: i32, c: i32) -> i32 {
    let (low, high) = if a < b { (a, b) } else { (b, a) };
    if c < low {
        low
    } else if c > high {
        high
    } else {
        c
    }
}

impl Neighbours {
    /// The vector expected for a quarter, `own` being those before it in the same macroblock. That of the first one stands for a whole
    /// macroblock too.
    pub fn predict(&self, quarter: usize, own: &Quarters) -> Vector {
        let of = |vectors: Option<Quarters>, quarter: usize| vectors.map(|vectors| vectors[quarter]);
        let around = match quarter {
            0 => [of(self.left, 1), of(self.above, 2), of(self.above_right, 2)],
            1 => [Some(own[0]), of(self.above, 3), of(self.above_right, 2)],
            2 => [of(self.left, 3), Some(own[0]), Some(own[1])],
            _ => [Some(own[2]), Some(own[0]), Some(own[1])],
        };
        let mut known = around.iter().flatten();
        if let (Some(&only), None) = (known.next(), known.next()) {
            return only;
        }
        let [a, b, c] = around.map(Option::unwrap_or_default);
        [median(a[0], b[0], c[0]), median(a[1], b[1], c[1])]
    }
}

/// The codes of the ranges that are used.
pub const SMALLEST_RANGE: u32 = 1;
pub const LARGEST_RANGE: u32 = 4;
/// Half samples that the vectors of the range code 0 would reach; every code doubles them.
const UNIT: i32 = 16;

const fn limit(range: u32) -> i32 {
    UNIT << range
}

/// The vectors that a range holds.
pub const fn reach(range: u32) -> Reach {
    Reach {
        limit: limit(range),
        area: Area::Everywhere,
    }
}

/// The smallest code of a range that holds all vectors.
pub fn range_of(vectors: &[Vector]) -> u32 {
    let holds = |range: &u32| {
        let limit = limit(*range);
        vectors.iter().flatten().all(|part| (-limit..limit).contains(part))
    };
    (SMALLEST_RANGE..LARGEST_RANGE).find(holds).unwrap_or(LARGEST_RANGE)
}

pub fn put_vector(out: &mut BitWriter, vector: Vector, predictor: Vector, range: u32) {
    let rest_bits = range - 1;
    for axis in 0..2 {
        let difference = wrapped(vector[axis] - predictor[axis], limit(range));
        if difference == 0 {
            put_code(out, &VECTOR_DIFFERENCES, 0);
            continue;
        }
        let offset = difference.abs() - 1;
        let code = (offset >> rest_bits) + 1;
        put_code(out, &VECTOR_DIFFERENCES, (code * difference.signum()) as i8);
        out.put((offset & ((1 << rest_bits) - 1)) as u32, rest_bits);
    }
}

/// The vector of the chroma blocks: the mean of the four, of which sixteenths go to the nearest half sample.
pub fn chroma_vector(quarters: &Quarters) -> Vector {
    std::array::from_fn(|axis| {
        let sum: i32 = quarters.iter().map(|vector| vector[axis]).sum();
        let nearest = match sum & 15 {
            0..=2 => 0,
            3..=13 => 1,
            _ => 2,
        };
        ((sum >> 4) << 1) + nearest
    })
}

/// Vectors into both pictures along those that the later picture has in the same place, by the distances from the picture before and from the
/// one after (which is negative).
pub fn direct_vectors(quarters: Quarters, [from_before, from_after]: [i32; 2]) -> [Quarters; 2] {
    let way = from_before - from_after;
    [from_before, from_after].map(|distance| quarters.map(|vector| vector.map(|part| part * distance / way)))
}
