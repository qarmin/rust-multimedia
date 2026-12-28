//! Entropy coding, SMPTE RDD 36, section 7.1.

use super::picture::Scan;
use crate::decoders::common::bit_reader::BitReader;

pub(super) const COEFFICIENTS: usize = 64;
/// Eight macroblocks of 4:4:4.
pub(super) const MAX_BLOCKS: usize = 32;
const FAULT: &str = "ProRes coefficients";
/// Fewer bits than this at the end are padding when they are zero.
const MAX_PADDING: usize = 31;
/// Bits of the longest code of a run or level.
const MAX_CODE: u32 = 35;

/// Codes of Golomb and Rice for small numbers, exponential Golomb codes for others.
#[derive(Clone, Copy)]
struct Codebook {
    /// Longest prefix of the first kind.
    last_rice: u32,
    rice_order: u32,
    exponential_order: u32,
}

const fn combined(last_rice: u32, rice_order: u32, exponential_order: u32) -> Codebook {
    Codebook {
        last_rice,
        rice_order,
        exponential_order,
    }
}

const fn exponential(order: u32) -> Codebook {
    combined(0, order, order + 1)
}

const FIRST_DC: Codebook = exponential(5);
/// By the size of the last difference, table 9.
const DC: [Codebook; 4] = [exponential(0), exponential(1), combined(1, 2, 3), exponential(3)];
/// By the last run, table 10.
const RUN: [Codebook; 16] = [
    combined(2, 0, 1),
    combined(2, 0, 1),
    combined(1, 0, 1),
    combined(1, 0, 1),
    exponential(0),
    combined(1, 1, 2),
    combined(1, 1, 2),
    combined(1, 1, 2),
    combined(1, 1, 2),
    exponential(1),
    exponential(1),
    exponential(1),
    exponential(1),
    exponential(1),
    exponential(1),
    exponential(2),
];
/// By the last level, table 11.
const LEVEL: [Codebook; 9] = [
    combined(2, 0, 2),
    combined(1, 0, 1),
    combined(2, 0, 1),
    exponential(0),
    exponential(1),
    exponential(1),
    exponential(1),
    exponential(1),
    exponential(2),
];
const FIRST_DC_DIFFERENCE: i32 = 3;
const FIRST_RUN: u32 = 4;
const FIRST_LEVEL: u32 = 1;

/// Zeros in front of a code, and one more entry for all that are too many.
const LEVELS: usize = 20;

/// How to read a code that begins with a certain number of zeros.
#[derive(Clone, Copy)]
struct Code {
    /// Bits of the whole code, zero for one that is too long.
    length: u32,
    /// Added to the code gives its number.
    offset: i32,
}

type Decoder = [Code; LEVELS];

impl Codebook {
    const fn decoder(self) -> Decoder {
        let mut codes = [Code { length: 0, offset: 0 }; LEVELS];
        let mut zeros = 0;
        while zeros < LEVELS as u32 - 1 {
            codes[zeros as usize] = if zeros <= self.last_rice {
                Code {
                    length: zeros + 1 + self.rice_order,
                    offset: ((zeros as i32) - 1) << self.rice_order,
                }
            } else {
                // as many bits as zeros follow behind those that mark this kind
                let bits = 2 * (zeros - self.last_rice - 1) + self.exponential_order + 1;
                Code {
                    length: if bits > 32 { 0 } else { self.last_rice + 1 + bits },
                    offset: ((self.last_rice as i32 + 1) << self.rice_order) - (1 << self.exponential_order),
                }
            };
            zeros += 1;
        }
        codes
    }
}

const fn decoders<const N: usize, const M: usize>(books: [Codebook; N]) -> [Decoder; M] {
    let mut decoders = [books[N - 1].decoder(); M];
    let mut index = 0;
    while index < N {
        decoders[index] = books[index].decoder();
        index += 1;
    }
    decoders
}

static FIRST_DC_DECODER: Decoder = FIRST_DC.decoder();
static DC_DECODERS: [Decoder; 4] = decoders(DC);
static RUN_DECODERS: [Decoder; 16] = decoders(RUN);
/// Filled up to a power of two.
static LEVEL_DECODERS: [Decoder; 16] = decoders(LEVEL);

/// Number and length of the code at the top of `window`, which is not zero for a valid one.
#[inline(always)]
fn read(decoder: &Decoder, window: u64) -> (u32, u32) {
    let code = decoder[(window.leading_zeros() as usize).min(LEVELS - 1)];
    let bits = window >> (64 - code.length.max(1));
    ((bits as u32).wrapping_add_signed(code.offset), code.length)
}

#[inline(always)]
fn read_signed(decoder: &Decoder, bits: &mut BitReader<'_>) -> Result<i32, &'static str> {
    let (symbol, length) = read(decoder, bits.window());
    if length == 0 {
        return Err(FAULT);
    }
    bits.skip(length);
    Ok((symbol >> 1) as i32 ^ -((symbol & 1) as i32))
}

/// Coefficients of a block, row by row.
pub(super) type Block = [i32; COEFFICIENTS];

/// Reads the coefficients of `count` blocks, a power of two. They keep what was read before an error.
#[inline(always)]
pub(super) fn read_coefficients(
    data: &[u8],
    count: usize,
    scan: &Scan,
    blocks: &mut [Block; MAX_BLOCKS],
) -> Result<(), &'static str> {
    if data.is_empty() {
        return Ok(());
    }
    let mut bits = BitReader::new(data);
    let mut value = read_signed(&FIRST_DC_DECODER, &mut bits)?;
    blocks[0][0] = value;
    let mut difference = FIRST_DC_DIFFERENCE;
    for block in 1..count {
        let decoder = &DC_DECODERS[difference.unsigned_abs().min(3) as usize];
        let next = read_signed(decoder, &mut bits)?;
        difference = if difference < 0 { next.wrapping_neg() } else { next };
        value = value.wrapping_add(difference);
        blocks[block][0] = value;
    }
    let block_bits = count.trailing_zeros();
    let end = count * COEFFICIENTS;
    let mut position = count;
    let (mut run, mut level) = (FIRST_RUN, FIRST_LEVEL);
    while bits.remaining() > MAX_PADDING || bits.peek(bits.remaining() as u32) != 0 {
        let window = bits.window();
        let run_length;
        (run, run_length) = read(&RUN_DECODERS[run.min(15) as usize], window);
        // a level and its sign behind a short run lie in the same window
        let (window, skipped) = if run_length < BitReader::WINDOW_BITS - MAX_CODE {
            (window << run_length, 0)
        } else {
            bits.skip(run_length);
            (bits.window(), run_length)
        };
        let level_length;
        (level, level_length) = read(&LEVEL_DECODERS[level.min(15) as usize], window);
        if run_length == 0 || level_length == 0 {
            return Err(FAULT);
        }
        bits.skip(run_length - skipped + level_length + 1);
        position = position.saturating_add(run as usize);
        if position >= end {
            return Err(FAULT);
        }
        let sign = -((window << level_length >> 63) as i32);
        let value = level.saturating_add(1).min(i32::MAX as u32) as i32;
        blocks[position & (count - 1)][usize::from(scan[position >> block_bits])] = (value ^ sign) - sign;
        position += 1;
    }
    if bits.is_overread() { Err(FAULT) } else { Ok(()) }
}

/// Transparency of a slice row by row, section 7.1.2; `is_deep` tells 16 from 8 bits. The data may end behind the first `needed` values, but no
/// run may go beyond them unless there is data for all.
pub(super) fn read_alpha(data: &[u8], is_deep: bool, needed: usize, values: &mut [u16]) -> Result<(), &'static str> {
    const FAULT: &str = "ProRes transparency";
    let (difference_bits, short_bits) = if is_deep { (16, 7) } else { (8, 4) };
    let mut bits = BitReader::new(data);
    let mask = (1 << difference_bits) - 1;
    let mut value = -1;
    let mut done = 0;
    while done < values.len() && done != needed {
        let is_escaped = bits.flag();
        let difference = if is_escaped {
            bits.read(difference_bits) as i32
        } else {
            let code = bits.read(short_bits) as i32;
            let distance = (code >> 1) + 1;
            if code & 1 == 0 { distance } else { -distance }
        };
        value = (value + difference) & mask;
        let run = if bits.flag() {
            1
        } else {
            match bits.read(4) {
                0 => bits.read(11) as usize + 1,
                short => short as usize + 1,
            }
        };
        if bits.is_overread() {
            return Err(FAULT);
        }
        let end = (done + run).min(values.len());
        values[done..end].fill(value as u16);
        done += run;
    }
    if done == needed || done == values.len() {
        Ok(())
    } else {
        Err(FAULT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_of_the_specification() {
        let read = |book: Codebook, code: u32| read(&book.decoder(), u64::from(code) << 32).0;
        // order 0: 1, 010, 011, 00100
        assert_eq!(read(exponential(0), 1 << 31), 0);
        assert_eq!(read(exponential(0), 0b011 << 29), 2);
        assert_eq!(read(exponential(0), 0b00100 << 27), 3);
        // two prefixes of Rice codes with two more bits, then exponential codes of order 3 behind two zeros
        assert_eq!(read(combined(1, 2, 3), 0b0111 << 28), 7);
        assert_eq!(read(combined(1, 2, 3), 0b00_1000 << 26), 8);
        assert_eq!(read(combined(1, 2, 3), 0b00_1111 << 26), 15);
        assert_eq!(super::read(&exponential(0).decoder(), 0).1, 0);
    }

    #[test]
    fn longest_codes_fit_into_a_window() {
        let decoders = RUN_DECODERS.iter().chain(&LEVEL_DECODERS).flatten();
        assert_eq!(decoders.map(|code| code.length).max(), Some(MAX_CODE));
    }

    #[test]
    fn runs_of_transparency_must_fit() {
        // difference +1 and a run of two values: 0 0000 0 0001
        let data = [0, 0b0100_0000];
        assert_eq!(read_alpha(&data, false, 2, &mut [9; 2]), Ok(()));
        assert_eq!(read_alpha(&data, false, 1, &mut [9; 2]), Ok(()));
        assert_ne!(read_alpha(&data, false, 1, &mut [9]), Ok(()));
        assert_ne!(read_alpha(&data, false, 4, &mut [9; 4]), Ok(()));
    }

    #[test]
    fn transparency_is_told_by_differences() {
        // 200 as an escaped difference to -1, once; 3 less, once; 60 modulo 256 further on, for the rest
        // 1 11001001 1, 0 0101 1, 1 00111100 0 0001
        let data = [0b1110_0100, 0b1100_1011, 0b1001_1110, 0b0000_0100];
        let mut values = [0; 4];
        assert_eq!(read_alpha(&data, false, 4, &mut values), Ok(()));
        assert_eq!(values, [200, 197, 1, 1]);
        // with 16 bits: +1 for the first, -64 modulo 65536 for the second
        let data = [0b0000_0000, 0b1011_1111, 0b1100_0000];
        let mut values = [9; 2];
        assert_eq!(read_alpha(&data, true, 2, &mut values), Ok(()));
        assert_eq!(values, [0, 65_472]);
    }
}
