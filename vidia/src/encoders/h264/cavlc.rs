//! Residual blocks in CAVLC, ITU-T H.264 section 9.2 read backwards.

use super::{
    bits::BitWriter,
    tables::codes::{COEFFICIENT_TOKENS, Code, RUNS_BEFORE, TOTAL_ZEROS, TOTAL_ZEROS_DC_420},
};

const MAX_TRAILING_ONES: usize = 3;
const MAX_SUFFIX_LENGTH: u32 = 6;
const ESCAPE_PREFIX: u32 = 15;
const ESCAPE_SUFFIX_BITS: u32 = 12;

/// Which neighbours decide about the code of the number of coefficients.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Context {
    /// `nC` from the neighbouring blocks.
    Neighbours(u8),
    ChromaDc,
}

impl Context {
    /// Column of table 9-5.
    const fn column(self) -> usize {
        match self {
            Self::Neighbours(0..=1) => 0,
            Self::Neighbours(2..=3) => 1,
            Self::Neighbours(4..=7) => 2,
            Self::Neighbours(_) => 3,
            Self::ChromaDc => 4,
        }
    }
}

fn write_code(bits: &mut BitWriter, (length, code): Code) {
    bits.put(u32::from(code), u32::from(length));
}

fn write_level(bits: &mut BitWriter, level_code: u32, suffix_length: u32) {
    if suffix_length == 0 {
        match level_code {
            0..=13 => bits.put(1, level_code + 1),
            14..=29 => {
                bits.put(1, 15);
                bits.put(level_code - 14, 4);
            }
            _ => write_escape(bits, level_code - 30),
        }
    } else if level_code < (ESCAPE_PREFIX << suffix_length) {
        bits.put(1, (level_code >> suffix_length) + 1);
        bits.put(level_code & ((1 << suffix_length) - 1), suffix_length);
    } else {
        write_escape(bits, level_code - (ESCAPE_PREFIX << suffix_length));
    }
}

/// Prefix 15 holds 12 bits of the remainder, every longer prefix one more bit and starts where the shorter ended.
fn write_escape(bits: &mut BitWriter, remainder: u32) {
    let mut prefix = ESCAPE_PREFIX;
    loop {
        let size = prefix - 3;
        let start = if prefix == ESCAPE_PREFIX {
            0
        } else {
            (1 << size) - (1 << ESCAPE_SUFFIX_BITS)
        };
        if remainder - start < (1 << size) {
            bits.put(1, prefix + 1);
            bits.put(remainder - start, size);
            return;
        }
        prefix += 1;
    }
}

/// Writes the levels of one block given in scan order (`coefficients.len()` is its maximum number of coefficients) and
/// returns how many of them are not zero.
pub(super) fn write_block(bits: &mut BitWriter, coefficients: &[i16], context: Context) -> u8 {
    let nonzero: Vec<(usize, i32)> = coefficients
        .iter()
        .map(|&level| i32::from(level))
        .enumerate()
        .filter(|&(_, value)| value != 0)
        .collect();
    let total = nonzero.len();
    let ones = nonzero
        .iter()
        .rev()
        .take(MAX_TRAILING_ONES)
        .take_while(|&&(_, value)| value.abs() == 1)
        .count();
    write_code(bits, COEFFICIENT_TOKENS[context.column()][total][ones]);
    if total == 0 {
        return 0;
    }
    let mut suffix_length = u32::from(total > 10 && ones < MAX_TRAILING_ONES);
    for (index, &(_, value)) in nonzero.iter().rev().enumerate() {
        if index < ones {
            bits.flag(value < 0);
            continue;
        }
        let mut level_code = if value > 0 {
            value as u32 * 2 - 2
        } else {
            value.unsigned_abs() * 2 - 1
        };
        if index == ones && ones < MAX_TRAILING_ONES {
            level_code -= 2;
        }
        write_level(bits, level_code, suffix_length);
        if suffix_length == 0 {
            suffix_length = 1;
        }
        if value.unsigned_abs() > (3 << (suffix_length - 1)) && suffix_length < MAX_SUFFIX_LENGTH {
            suffix_length += 1;
        }
    }
    let last = nonzero[total - 1].0;
    let mut zeros_left = last + 1 - total;
    if total < coefficients.len() {
        let table = match context {
            Context::ChromaDc => TOTAL_ZEROS_DC_420[total - 1],
            Context::Neighbours(_) => TOTAL_ZEROS[total - 1],
        };
        write_code(bits, table[zeros_left]);
    }
    for pair in nonzero.windows(2).rev() {
        if zeros_left == 0 {
            break;
        }
        let run = pair[1].0 - pair[0].0 - 1;
        write_code(bits, RUNS_BEFORE[zeros_left.min(RUNS_BEFORE.len()) - 1][run]);
        zeros_left -= run;
    }
    total as u8
}
