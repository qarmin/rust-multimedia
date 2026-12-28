//! Motion vectors and their prediction in progressive pictures: sections 8.3.5 and 8.4.5 of the standard.

use super::{
    header::{Parsed, malformed},
    picture::MotionRange,
    tables::Tables,
};
use crate::decoders::common::blocks::bits::{BitReader, CodeTable};

/// In quarter samples.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Vector {
    pub(super) x: i32,
    pub(super) y: i32,
}

impl Vector {
    pub(super) const ZERO: Self = Self { x: 0, y: 0 };

    pub(super) const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    pub(super) fn map(self, change: impl Fn(i32) -> i32) -> Self {
        Self {
            x: change(self.x),
            y: change(self.y),
        }
    }

    pub(super) fn zip(self, other: Self, join: impl Fn(i32, i32) -> i32) -> Self {
        Self {
            x: join(self.x, other.x),
            y: join(self.y, other.y),
        }
    }

    /// Sum with a difference that wraps around at the range of the picture.
    pub(super) const fn wrapping_add(self, difference: Self, (limit_x, limit_y): (i32, i32)) -> Self {
        Self {
            x: wrap(self.x + difference.x, limit_x),
            y: wrap(self.y + difference.y, limit_y),
        }
    }

    pub(super) const fn distance(self, other: Self) -> i32 {
        (self.x - other.x).abs() + (self.y - other.y).abs()
    }
}

pub(super) const fn wrap(value: i32, limit: i32) -> i32 {
    ((value + limit) & (2 * limit - 1)) - limit
}

pub(super) fn median(a: i32, b: i32, c: i32) -> i32 {
    a.max(b).min(a.min(b).max(c))
}

pub(super) fn median_of_vectors([a, b, c]: [Vector; 3]) -> Vector {
    Vector::new(median(a.x, b.x, c.x), median(a.y, b.y, c.y))
}

/// Mean of the two in the middle.
fn median_of_four(values: [i32; 4]) -> i32 {
    let least = values.into_iter().fold(i32::MAX, i32::min);
    let most = values.into_iter().fold(i32::MIN, i32::max);
    (values.iter().sum::<i32>() - least - most) / 2
}

/// One vector for the inter blocks of a macroblock, or `None` if it counts as intra.
pub(super) fn combine(vectors: &[Vector]) -> Option<Vector> {
    match *vectors {
        [a, b, c, d] => Some(Vector::new(
            median_of_four([a.x, b.x, c.x, d.x]),
            median_of_four([a.y, b.y, c.y, d.y]),
        )),
        [a, b, c] => Some(median_of_vectors([a, b, c])),
        [a, b] => Some(a.zip(b, i32::midpoint)),
        _ => None,
    }
}

/// Motion of one block of 8x8.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Motion {
    pub(super) vector: Vector,
    /// Refers to the field of the other parity.
    pub(super) is_opposite: bool,
    pub(super) is_intra: bool,
}

impl Motion {
    pub(super) const INTRA: Self = Self {
        vector: Vector::ZERO,
        is_opposite: false,
        is_intra: true,
    };

    pub(super) const fn new(vector: Vector) -> Self {
        Self {
            vector,
            is_opposite: false,
            is_intra: false,
        }
    }
}

/// Motion of all blocks of a picture, two in each direction for a macroblock.
#[derive(Debug, Clone, Default)]
pub(super) struct MotionField {
    pub(super) blocks: Vec<Motion>,
    /// Blocks in a row.
    width: usize,
}

impl MotionField {
    pub(super) fn reset(&mut self, (columns, rows): (usize, usize)) {
        self.width = columns * 2;
        self.blocks.clear();
        self.blocks.resize(4 * columns * rows, Motion::default());
    }

    /// Of the block next to others; `None` outside the slice.
    pub(super) fn get(&self, x: i32, y: i32, first_row: usize) -> Option<Motion> {
        let (x, y) = (usize::try_from(x).ok()?, usize::try_from(y).ok()?);
        (x < self.width && y >= 2 * first_row).then(|| self.blocks.get(y * self.width + x).copied())?
    }

    pub(super) fn set(&mut self, (x, y): (usize, usize), block: usize, motion: Motion) {
        self.blocks[(2 * y + block / 2) * self.width + 2 * x + block % 2] = motion;
    }

    pub(super) fn fill(&mut self, macroblock: (usize, usize), motion: Motion) {
        for block in 0..4 {
            self.set(macroblock, block, motion);
        }
    }

    pub(super) fn of_macroblock(&self, (x, y): (usize, usize)) -> [Motion; 4] {
        std::array::from_fn(|block| self.blocks[(2 * y + block / 2) * self.width + 2 * x + block % 2])
    }

    /// Neighbors of a macroblock with one vector: above, above at the side, left.
    pub(super) fn around_macroblock(&self, (x, y): (usize, usize), first_row: usize) -> [Option<Motion>; 3] {
        self.around(x, y, first_row, 1)
    }

    /// The same in fields, where the last macroblock of a row looks at the other block above at the left.
    pub(super) fn around_field_macroblock(&self, (x, y): (usize, usize), first_row: usize) -> [Option<Motion>; 3] {
        self.around(x, y, first_row, 2)
    }

    fn around(&self, x: usize, y: usize, first_row: usize, back: i32) -> [Option<Motion>; 3] {
        let is_last = 2 * x + 2 == self.width;
        let (x, y) = (2 * x as i32, 2 * y as i32);
        let side = if is_last { x - back } else { x + 2 };
        [(x, y - 1), (side, y - 1), (x - 1, y)].map(|(x, y)| self.get(x, y, first_row))
    }

    /// Neighbors of one of four blocks in the same order.
    /// Early encoders went to the end of the row before for the one above at the left of the first column.
    pub(super) fn around_block(
        &self,
        (x, y): (usize, usize),
        block: usize,
        first_row: usize,
        is_early: bool,
    ) -> [Option<Motion>; 3] {
        let (is_first, is_last) = (x == 0, 2 * x + 2 == self.width);
        let (x, y) = (2 * x as i32, 2 * y as i32);
        let places = match block {
            0 if is_first && is_early => [(x, y - 1), (self.width as i32 - 1, y - 2), (x - 1, y)],
            0 => [(x, y - 1), (if is_first { x + 1 } else { x - 1 }, y - 1), (x - 1, y)],
            1 => [(x + 1, y - 1), (if is_last { x } else { x + 2 }, y - 1), (x, y)],
            2 => [(x, y), (x + 1, y), (x - 1, y + 1)],
            _ => [(x + 1, y), (x, y), (x, y + 1)],
        };
        places.map(|(x, y)| self.get(x, y, first_row))
    }
}

/// Predictor from the neighbors before it is kept near the picture.
pub(super) fn predict([above, side, left]: [Option<Motion>; 3]) -> Vector {
    let vector = |motion: Option<Motion>| motion.map_or(Vector::ZERO, |motion| motion.vector);
    match (above, side, left) {
        (Some(only), None, None) => only.vector,
        (Some(_), ..) => median_of_vectors([above, side, left].map(vector)),
        (None, ..) => vector(left),
    }
}

/// Keeps a block of a macroblock near the picture. `position` is that of the block and `size` that of the picture.
#[derive(Clone, Copy)]
pub(super) struct Bounds {
    pub(super) position: (i32, i32),
    pub(super) size: (i32, i32),
    /// Farthest place left of the picture or above it.
    pub(super) least: i32,
}

impl Bounds {
    /// All in quarter samples.
    pub(super) const fn new((x, y): (usize, usize), block: Option<usize>, (columns, rows): (usize, usize)) -> Self {
        const SIDE: i32 = 64;
        let (inner, least) = match block {
            Some(block) => (((block % 2) as i32 * SIDE / 2, (block / 2) as i32 * SIDE / 2), -28),
            None => ((0, 0), -60),
        };
        Self {
            position: (x as i32 * SIDE + inner.0, y as i32 * SIDE + inner.1),
            size: (columns as i32 * SIDE, rows as i32 * SIDE),
            least,
        }
    }

    /// For bidirectional pictures of the main profile, which count in samples of half the size.
    pub(super) const fn halved((x, y): (usize, usize), (columns, rows): (usize, usize)) -> Self {
        const SIDE: i32 = 32;
        Self {
            position: (x as i32 * SIDE, y as i32 * SIDE),
            size: (columns as i32 * SIDE, rows as i32 * SIDE),
            least: -28,
        }
    }

    pub(super) fn keep_near(self, vector: Vector) -> Vector {
        const FROM_END: i32 = 4;
        let near =
            |value: i32, position: i32, size: i32| (value + position).clamp(self.least, size - FROM_END) - position;
        Vector::new(
            near(vector.x, self.position.0, self.size.0),
            near(vector.y, self.position.1, self.size.1),
        )
    }
}

/// Reads which of two neighbors is the predictor if they differ too much from the median.
pub(super) fn choose(bits: &mut BitReader<'_>, predicted: Vector, neighbors: [Option<Motion>; 3]) -> Vector {
    const FAR: i32 = 32;
    let [Some(above), _, Some(left)] = neighbors else {
        return predicted;
    };
    if predicted.distance(above.vector) <= FAR && predicted.distance(left.vector) <= FAR {
        return predicted;
    }
    if bits.flag() { above.vector } else { left.vector }
}

/// What the code of a vector says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Difference {
    /// `None` for intra.
    pub(super) vector: Option<Vector>,
    /// Coefficients follow.
    pub(super) has_more: bool,
}

pub(super) fn read_difference(
    bits: &mut BitReader<'_>,
    tables: &Tables,
    table: usize,
    is_half: bool,
    range: MotionRange,
) -> Parsed<Difference> {
    const WITH_MORE: u8 = 37;
    const PLAIN: u8 = 35;
    const INTRA: u8 = 36;
    let table: &CodeTable<u8> = &tables.motion[table];
    let Some(index) = table.read(bits) else {
        return malformed("VC-1 motion vector");
    };
    let index = index + 1;
    let has_more = index >= WITH_MORE;
    let index = if has_more { index - WITH_MORE } else { index };
    let vector = match index {
        INTRA => return Ok(Difference { vector: None, has_more }),
        PLAIN => {
            let less = u32::from(is_half);
            let x = bits.read(range.bits.0 - less) as i32;
            Vector::new(x, bits.read(range.bits.1 - less) as i32)
        }
        _ => {
            let x = read_component(bits, index % 6, is_half);
            Vector::new(x, read_component(bits, index / 6, is_half))
        }
    };
    let vector = if is_half { vector.map(|value| value * 2) } else { vector };
    Ok(Difference {
        vector: Some(vector),
        has_more,
    })
}

fn read_component(bits: &mut BitReader<'_>, index: u8, is_half: bool) -> i32 {
    const SIZES: [u32; 6] = [0, 2, 3, 4, 5, 8];
    const OFFSETS: [i32; 6] = [0, 1, 3, 7, 15, 31];
    const LONGEST: u8 = 5;
    if index == 0 {
        return 0;
    }
    let value = bits.read(SIZES[usize::from(index)] - u32::from(is_half && index == LONGEST)) as i32;
    let magnitude = (value >> 1) + OFFSETS[usize::from(index)];
    if value & 1 != 0 { -magnitude } else { magnitude }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn differences_wrap_around() {
        let sum = Vector::new(250, -120).wrapping_add(Vector::new(10, -10), (256, 128));
        assert_eq!(sum, Vector::new(-252, 126));
    }

    #[test]
    fn combined_vectors() {
        let vector = |x| Vector::new(x, -x);
        assert_eq!(combine(&[1, 9, 4, 6].map(vector)), Some(vector(5)));
        assert_eq!(combine(&[1, 9, 4].map(vector)), Some(vector(4)));
        assert_eq!(combine(&[1, 4].map(vector)), Some(vector(2)));
        assert_eq!(combine(&[vector(1)]), None);
    }

    #[test]
    fn vectors_stay_near_the_picture() {
        let bounds = Bounds::new((0, 1), None, (2, 2));
        assert_eq!(bounds.keep_near(Vector::new(-100, 200)), Vector::new(-60, 60));
        let bounds = Bounds::new((1, 0), Some(3), (2, 2));
        assert_eq!(bounds.keep_near(Vector::new(0, -100)), Vector::new(0, -60));
    }
}
