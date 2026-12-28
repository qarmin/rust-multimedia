//! Motion vectors of the unrestricted mode (annex D), in halves of a sample.

use crate::decoders::{
    common::blocks::bits::BitReader,
    mpeg4::motion::{Vector, VectorReader},
};

/// Which vectors a picture may have and how their differences are coded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum VectorRange {
    /// 16 samples to each side.
    #[default]
    Short,
    /// 31.5 samples to each side, with the codes of the short ones.
    Double,
    /// With the codes of table D.3, which reach over any picture.
    Long,
}

const LARGEST_SHORT: i32 = 32;
const LARGEST_DOUBLE: i32 = 63;
/// The difference that stands for its counterpart as well is this much away from it.
const COUNTERPART: i32 = 64;
const LARGEST_LONG_DIFFERENCE: i32 = 4095;

impl VectorRange {
    pub(super) fn read(
        self,
        reader: &VectorReader,
        bits: &mut BitReader<'_>,
        predicted: Vector,
    ) -> Result<Vector, &'static str> {
        match self {
            Self::Short => reader.read(bits, predicted, 1),
            Self::Double => {
                let x = in_double_range(predicted[0], reader.difference(bits)?);
                Ok([x, in_double_range(predicted[1], reader.difference(bits)?)])
            }
            Self::Long => {
                let difference = [long_difference(bits)?, long_difference(bits)?];
                // six zeros, behind which a one keeps start codes out
                if difference == [1, 1] && !bits.flag() {
                    return Err("marker bit of a motion vector");
                }
                Ok([predicted[0] + difference[0], predicted[1] + difference[1]])
            }
        }
    }
}

/// A prediction far from zero gives the vector its sign, otherwise it is less than 16 samples away.
const fn in_double_range(predicted: i32, difference: i32) -> i32 {
    let sum = predicted + difference;
    if predicted > LARGEST_SHORT && sum > LARGEST_DOUBLE {
        sum - COUNTERPART
    } else if predicted < 1 - LARGEST_SHORT && sum < -LARGEST_DOUBLE {
        sum + COUNTERPART
    } else {
        sum
    }
}

/// Table D.3: behind a zero the bits of the number below its highest one, each followed by a one, then the sign and a
/// zero.
fn long_difference(bits: &mut BitReader<'_>) -> Result<i32, &'static str> {
    if bits.flag() {
        return Ok(0);
    }
    let mut value = 1;
    loop {
        let bit = bits.flag();
        if !bits.flag() {
            return Ok(if bit { -value } else { value });
        }
        value = value << 1 | i32::from(bit);
        if value > LARGEST_LONG_DIFFERENCE {
            return Err("code of a motion vector");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_differences_are_interleaved() {
        // the example of the standard
        let mut bits = BitReader::new(&[0b0110_1111, 0b0000_0000]);
        assert_eq!(long_difference(&mut bits), Ok(-13));
        assert_eq!(bits.position(), 9);
        long_difference(&mut BitReader::new(&[0x7F, 0xFF, 0xFF, 0xFF])).unwrap_err();
    }

    #[test]
    fn six_zeros_are_followed_by_a_one() {
        let reader = VectorReader::new();
        let read = |byte: u8| VectorRange::Long.read(&reader, &mut BitReader::new(&[byte]), [4, -9]);
        assert_eq!(read(0b0000_0010), Ok([5, -8]));
        read(0).unwrap_err();
        assert_eq!(read(0b1100_0000), Ok([4, -9]));
    }

    #[test]
    fn far_predictions_keep_the_sign() {
        assert_eq!(in_double_range(32, 31), 63);
        assert_eq!(in_double_range(-31, -32), -63);
        assert_eq!(in_double_range(33, 31), 0);
        assert_eq!(in_double_range(63, -32), 31);
        assert_eq!(in_double_range(-32, -32), 0);
        assert_eq!(in_double_range(-63, 31), -32);
    }
}
