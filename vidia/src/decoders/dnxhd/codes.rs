//! Codes of variable length, SMPTE ST 2019-1, section 8.2.

use std::array;

use super::tables::Codes;
use crate::decoders::common::bit_reader::BitReader;

pub(super) const COEFFICIENTS: usize = 64;
const MAX_LENGTH: usize = 16;
const AMPLITUDE: u16 = 0x7F;
/// Marks of an amplitude: a run of zeros comes before it, it is larger than its code tells.
const RUN_FOLLOWS: u16 = 1 << 7;
const INDEX_FOLLOWS: u16 = 1 << 8;
const FAULT: &str = "DNxHD coefficients";

/// The place in the block of every coefficient in the order of the stream, figure 48.
const ZIGZAG: [u8; COEFFICIENTS] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21,
    28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54,
    47, 55, 62, 63,
];

/// Codes up to this length are looked up at once.
const SHORT_LENGTH: usize = 9;
/// Bits of a length in the table of short codes.
const LENGTH_BITS: u32 = 4;

/// Codes that rise with their length and, within a length, with the place of their symbol. They use up all numbers of
/// 16 bits.
pub(super) struct CodeTable<const N: usize> {
    /// The codes of a length or shorter are below this in 16 bits.
    limits: [u32; MAX_LENGTH],
    /// Added to a code of this length gives the index of its symbol.
    offsets: [i32; MAX_LENGTH],
    symbols: [u16; N],
    /// Symbol and length by the next [`SHORT_LENGTH`] bits, zero for longer codes.
    short: [u16; 1 << SHORT_LENGTH],
}

impl<const N: usize> CodeTable<N> {
    /// `counts` tells how many codes have each length from one bit on.
    pub(super) const fn new(counts: [u16; MAX_LENGTH], symbols: [u16; N]) -> Self {
        let mut limits = [0; MAX_LENGTH];
        let mut offsets = [0; MAX_LENGTH];
        let mut code = 0;
        let mut index = 0;
        let mut length = 0;
        while length < MAX_LENGTH {
            code <<= 1;
            offsets[length] = index - code;
            code += counts[length] as i32;
            index += counts[length] as i32;
            limits[length] = (code as u32) << (MAX_LENGTH - 1 - length);
            length += 1;
        }
        let mut table = Self {
            limits,
            offsets,
            symbols,
            short: [0; 1 << SHORT_LENGTH],
        };
        let mut next = 0;
        while next < table.short.len() {
            let (symbol, length) = table.search((next << (MAX_LENGTH - SHORT_LENGTH)) as u32);
            if length as usize <= SHORT_LENGTH {
                table.short[next] = symbol << LENGTH_BITS | length as u16;
            }
            next += 1;
        }
        table
    }

    /// Symbol and length of the code at the top of 16 bits.
    const fn search(&self, next: u32) -> (u16, u32) {
        let mut length = 0;
        while length < MAX_LENGTH - 1 && next >= self.limits[length] {
            length += 1;
        }
        let code = (next >> (MAX_LENGTH - 1 - length)) as i32;
        (self.symbols[(self.offsets[length] + code) as usize], length as u32 + 1)
    }

    /// Symbol and length of the code at the top of `window`.
    #[inline(always)]
    fn read(&self, window: u64) -> (u16, u32) {
        let entry = self.short[(window >> (u64::BITS as usize - SHORT_LENGTH)) as usize];
        if entry == 0 {
            self.search((window >> (u64::BITS as usize - MAX_LENGTH)) as u32)
        } else {
            (entry >> LENGTH_BITS, u32::from(entry) % (1 << LENGTH_BITS))
        }
    }
}

/// Reads the difference of the first coefficient to the one before.
#[inline(always)]
fn read_dc(codes: &Codes, bits: &mut BitReader<'_>) -> i32 {
    let window = bits.window();
    let (count, length) = codes.dc_lengths.read(window);
    bits.skip(length + u32::from(count));
    if count == 0 {
        return 0;
    }
    let value = (window << length >> (u64::BITS - u32::from(count))) as i32;
    if value >> (count - 1) == 1 {
        value
    } else {
        value + 1 - (1 << count)
    }
}

/// How the coefficients of a block become numbers for the transform.
pub(super) struct Dequantizer {
    /// Weights times the factor of the macroblock.
    factors: [i32; COEFFICIENTS],
    roundings: [i32; COEFFICIENTS],
    /// Three or five bits.
    shift: u32,
    /// Valid samples do not give larger numbers, not even with the rounding of the encoder.
    limits: [i32; COEFFICIENTS],
    largest: i32,
}

impl Dequantizer {
    pub(super) fn new(weights: &[u8; COEFFICIENTS], factor: u32, shift: u32, largest: i32) -> Self {
        let unit = 1 << shift;
        let factors = weights.map(|weight| i32::from(weight) * factor as i32);
        Self {
            factors,
            roundings: array::from_fn(|position| {
                factors[position] / 2
                    + if i32::from(weights[position]) == unit {
                        0
                    } else {
                        unit / 2
                    }
            }),
            shift,
            limits: factors.map(|factor| largest + (factor >> shift)),
            largest,
        }
    }

    /// Equation 8.1.
    #[inline(always)]
    fn apply(&self, position: usize, amplitude: i32) -> i32 {
        (amplitude * self.factors[position] + self.roundings[position]) >> self.shift
    }
}

/// Coefficients of a block, row by row.
pub(super) type Block = [i32; COEFFICIENTS];

/// Reads a block, all of whose coefficients are zero before, and adds the prediction of its first one, which it
/// replaces. `index_bits` is the length of what follows a large amplitude. Returns whether there is more than the first
/// coefficient.
#[inline(always)]
pub(super) fn read_block(
    codes: &Codes,
    bits: &mut BitReader<'_>,
    index_bits: u32,
    dequantizer: &Dequantizer,
    prediction: &mut i32,
    block: &mut Block,
) -> Result<bool, &'static str> {
    *prediction += read_dc(codes, bits);
    block[0] = *prediction;
    if prediction.abs() > dequantizer.largest {
        return Err(FAULT);
    }
    let mut place = 1;
    loop {
        // the longest coefficient has two codes of 16 bits, a sign and an index
        let window = bits.window();
        let (symbol, mut length) = codes.amplitudes.read(window);
        if symbol == 0 {
            bits.skip(length);
            return Ok(place > 1);
        }
        let sign = -((window << length >> 63) as i32);
        length += 1;
        let mut amplitude = i32::from(symbol & AMPLITUDE);
        if symbol & INDEX_FOLLOWS != 0 {
            amplitude += (window << length >> (u64::BITS - index_bits)) as i32 * (i32::from(AMPLITUDE) / 2 + 1);
            length += index_bits;
        }
        if symbol & RUN_FOLLOWS != 0 {
            let (run, run_length) = codes.runs.read(window << length);
            place += usize::from(run);
            length += run_length;
        }
        bits.skip(length);
        let position = usize::from(*ZIGZAG.get(place).ok_or(FAULT)?);
        place += 1;
        let value = dequantizer.apply(position, amplitude);
        if value > dequantizer.limits[position] {
            return Err(FAULT);
        }
        block[position] = (value ^ sign) - sign;
    }
}

#[cfg(test)]
impl<const N: usize> CodeTable<N> {
    /// Code and length of a symbol.
    pub(super) fn find(&self, symbol: u16) -> (u32, u32) {
        (1..=MAX_LENGTH as u32)
            .flat_map(|length| (0..1 << length).map(move |code: u32| (code, length)))
            .find(|&(code, length)| self.read(u64::from(code) << (u64::BITS - length)) == (symbol, length))
            .unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::tables::{CODES_E1, CODES_E4},
        *,
    };

    #[test]
    fn codes_of_the_specification() {
        let read = |code: u64, length: u32| CODES_E1.amplitudes.read(code << (u64::BITS - length));
        assert_eq!(read(0b00, 2), (1, 2));
        assert_eq!(read(0b01, 2), (1 | RUN_FOLLOWS, 2));
        assert_eq!(read(0b1011, 4), (0, 4));
        assert_eq!(
            read(0b1111_1111_1110_1000, 16),
            (0x29 | RUN_FOLLOWS | INDEX_FOLLOWS, 16)
        );
        assert_eq!(CODES_E1.dc_lengths.read(0b1111_1000 << 56).0, 1);
        assert_eq!(CODES_E1.runs.read(0b1111_0010 << 56).0, 14);
    }

    #[test]
    fn largest_code_is_known() {
        for (codes, longest_run) in [(&CODES_E1, 62), (&CODES_E4, 56)] {
            assert_ne!(codes.amplitudes.read(u64::MAX).0, 0);
            assert_eq!(codes.runs.read(u64::MAX).0, longest_run);
        }
    }
}
