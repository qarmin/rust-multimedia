//! Differences of motion vectors in interlaced pictures: section 10.3.5.4.2 of the standard.

use super::super::{
    header::{Parsed, malformed},
    motion::Vector,
    picture::MotionRange,
};
use crate::decoders::common::blocks::bits::{BitReader, CodeTable};

/// Horizontal and vertical part are joined to one number with this many values for the first.
const COLUMNS: u8 = 9;

/// How differences are coded in a picture.
#[derive(Clone, Copy)]
pub(super) struct Differences<'t> {
    pub(super) table: &'t CodeTable<u8>,
    pub(super) range: MotionRange,
    /// Longer ones in each direction.
    pub(super) is_extended: (bool, bool),
}

impl Differences<'_> {
    /// For vectors into a frame or a field that is known.
    pub(super) fn read_plain(self, bits: &mut BitReader<'_>) -> Parsed<Vector> {
        const ESCAPE: u8 = 71;
        let Some(index) = self.table.read(bits) else {
            return malformed("VC-1 motion vector");
        };
        if index == ESCAPE {
            return Ok(self.read_escaped(bits));
        }
        let index = index + 1;
        let x = read_component(bits, index % COLUMNS, self.is_extended.0);
        Ok(Vector::new(
            x,
            read_component(bits, index / COLUMNS, self.is_extended.1),
        ))
    }

    /// Also tells whether the vector points into the field that is less likely.
    pub(super) fn read_with_field(self, bits: &mut BitReader<'_>) -> Parsed<(Vector, bool)> {
        const ESCAPE: u8 = 125;
        let Some(index) = self.table.read(bits) else {
            return malformed("VC-1 motion vector");
        };
        if index == ESCAPE {
            let Vector { x, y } = self.read_escaped(bits);
            return Ok((Vector::new(x, (y + (y & 1)) >> 1), y & 1 != 0));
        }
        let index = index + 1;
        let x = read_component(bits, index % COLUMNS, self.is_extended.0);
        let rest = index / COLUMNS;
        let y = read_component(bits, rest / 2, self.is_extended.1);
        Ok((Vector::new(x, y), rest & 1 != 0))
    }

    /// Without a sign, as the sum with the prediction wraps around.
    fn read_escaped(self, bits: &mut BitReader<'_>) -> Vector {
        let x = bits.read(self.range.bits.0) as i32;
        Vector::new(x, bits.read(self.range.bits.1) as i32)
    }
}

fn read_component(bits: &mut BitReader<'_>, class: u8, is_extended: bool) -> i32 {
    if class == 0 {
        return 0;
    }
    let class = u32::from(class);
    let value = bits.read(class + u32::from(is_extended)) as i32;
    let offset = if is_extended {
        (1 << class) - 1
    } else {
        1 << (class - 1)
    };
    let magnitude = (value >> 1) + offset;
    if value & 1 != 0 { -magnitude } else { magnitude }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn components() {
        let read = |byte: u8, class, is_extended| read_component(&mut BitReader::new(&[byte]), class, is_extended);
        assert_eq!(read(0b1000_0000, 0, false), 0);
        assert_eq!(read(0b1000_0000, 1, false), -1);
        assert_eq!(read(0b1000_0000, 3, false), 6);
        assert_eq!(read(0b1000_0000, 2, true), 5);
    }
}
