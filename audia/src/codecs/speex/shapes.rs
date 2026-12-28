//! The part of the sound that no prediction tells: short pieces from tables.

use super::tables::{
    BAND_SHAPES_8_128, BAND_SHAPES_10_32, SHAPES_5_64, SHAPES_5_256, SHAPES_8_128, SHAPES_10_16, SHAPES_10_32,
    SHAPES_20_32,
};
use crate::bits::BitReader;

/// Pieces of one size, from which a subframe is put together.
#[derive(Debug)]
pub(super) struct Shapes {
    values: &'static [i8],
    size: usize,
    index_bits: u32,
    has_sign: bool,
}

impl Shapes {
    pub(super) const FEW_LONG: Self = Self::new(&SHAPES_20_32, 20, 5);
    pub(super) const FEW: Self = Self::new(&SHAPES_10_16, 10, 4);
    pub(super) const SOME: Self = Self::new(&SHAPES_10_32, 10, 5);
    pub(super) const MEDIUM: Self = Self::new(&SHAPES_8_128, 8, 7);
    pub(super) const SHORT: Self = Self::new(&SHAPES_5_64, 5, 6);
    pub(super) const MANY_SHORT: Self = Self::new(&SHAPES_5_256, 5, 8);
    pub(super) const BAND_SOME: Self = Self::new(&BAND_SHAPES_10_32, 10, 5);
    pub(super) const BAND_SIGNED: Self = Self {
        has_sign: true,
        ..Self::new(&BAND_SHAPES_8_128, 8, 7)
    };

    const fn new(values: &'static [i8], size: usize, index_bits: u32) -> Self {
        Self {
            values,
            size,
            index_bits,
            has_sign: false,
        }
    }

    /// Adds the pieces with a level to a subframe.
    pub(super) fn add(&self, reader: &mut BitReader<'_>, level: f32, subframe: &mut [f32]) {
        const UNIT: f32 = 1.0 / 32.0;
        for piece in subframe.chunks_exact_mut(self.size) {
            let is_negative = self.has_sign && reader.bit();
            let row = reader.bits(self.index_bits) as usize * self.size;
            let factor = if is_negative { -UNIT } else { UNIT };
            for (sample, &value) in piece.iter_mut().zip(self.values.iter().skip(row)) {
                *sample += level * (factor * f32::from(value));
            }
        }
    }
}
