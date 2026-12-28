//! Tables that find a code of CAVLC by the bits that come next.

use crate::decoders::h264::tables::codes::{
    COEFFICIENT_TOKENS, Code, RUNS_BEFORE, TOTAL_ZEROS, TOTAL_ZEROS_DC_420, TOTAL_ZEROS_DC_422,
};

/// The length of a code in the lowest bits, then its value. Zero where there is no code.
pub(super) type Entry = u16;
const LENGTH_BITS: u32 = 5;

/// Value and length.
#[inline(always)]
pub(super) const fn unpack(entry: Entry) -> (usize, u32) {
    ((entry >> LENGTH_BITS) as usize, entry as u32 & ((1 << LENGTH_BITS) - 1))
}

/// Tokens are found by the zeros in front of the first one and by the bits behind it.
const BITS_BEHIND: u32 = 3;
const TOKEN_WIDTH: usize = 1 << BITS_BEHIND;
const TOKEN_TABLES: usize = 6;
const LONGEST_TOKEN: u32 = 16;
pub(super) type TokenTable = [[Entry; TOKEN_WIDTH]; LONGEST_TOKEN as usize];

/// The table whose codes all have the same length.
pub(super) const PLAIN_TABLE: usize = 3;
pub(super) const PLAIN_LENGTH: u32 = 6;

/// Values are four times the number of coefficients and the number of ones at their end.
pub(super) static TOKENS: [TokenTable; TOKEN_TABLES] = {
    let mut tables = [[[0; TOKEN_WIDTH]; LONGEST_TOKEN as usize]; TOKEN_TABLES];
    let mut table = 0;
    while table < TOKEN_TABLES {
        let mut token = 0;
        while token < 17 * 4 {
            let (length, bits) = COEFFICIENT_TOKENS[table][token / 4][token % 4];
            if length > 0 && table != PLAIN_TABLE {
                enter(&mut tables[table], length as u32, bits, token as Entry);
            }
            token += 1;
        }
        table += 1;
    }
    tables
};

const fn enter(table: &mut TokenTable, length: u32, bits: u16, token: Entry) {
    let zeros = bits.leading_zeros() + length - u16::BITS;
    let entry = token << LENGTH_BITS | length as Entry;
    if bits == 0 {
        // more zeros may follow
        let mut row = length as usize;
        while row < LONGEST_TOKEN as usize {
            table[row] = [entry; TOKEN_WIDTH];
            row += 1;
        }
        return;
    }
    let behind = length - zeros - 1;
    assert!(behind <= BITS_BEHIND, "a token has more bits than the table looks at");
    let first = (bits as usize & ((1 << behind) - 1)) << (BITS_BEHIND - behind);
    let mut index = first;
    while index < first + (1 << (BITS_BEHIND - behind)) {
        table[zeros as usize][index] = entry;
        index += 1;
    }
}

pub(super) static PLAIN_TOKENS: [Entry; 1 << PLAIN_LENGTH] = {
    let mut table = [0; 1 << PLAIN_LENGTH];
    let mut token = 0;
    while token < 17 * 4 {
        let (length, bits) = COEFFICIENT_TOKENS[PLAIN_TABLE][token / 4][token % 4];
        if length > 0 {
            table[bits as usize] = (token as Entry) << LENGTH_BITS | length as Entry;
        }
        token += 1;
    }
    table
};

pub(super) const ZEROS_BITS: u32 = 9;
type ZerosTable = [Entry; 1 << ZEROS_BITS];
const NO_ZEROS: ZerosTable = [0; 1 << ZEROS_BITS];

const fn direct(codes: &[Code]) -> ZerosTable {
    let mut table = NO_ZEROS;
    let mut value = 0;
    while value < codes.len() {
        let (length, bits) = (codes[value].0 as u32, codes[value].1 as usize);
        let first = bits << (ZEROS_BITS - length);
        let mut index = first;
        while index < first + (1 << (ZEROS_BITS - length)) {
            table[index] = (value as Entry) << LENGTH_BITS | length as Entry;
            index += 1;
        }
        value += 1;
    }
    table
}

const fn all<const N: usize>(codes: &[&[Code]; N]) -> [ZerosTable; N] {
    let mut tables = [NO_ZEROS; N];
    let mut index = 0;
    while index < N {
        tables[index] = direct(codes[index]);
        index += 1;
    }
    tables
}

/// By the number of coefficients less one.
pub(super) static ZEROS: [ZerosTable; 15] = all(&TOTAL_ZEROS);
pub(super) static ZEROS_DC_420: [ZerosTable; 3] = all(&TOTAL_ZEROS_DC_420);
pub(super) static ZEROS_DC_422: [ZerosTable; 7] = all(&TOTAL_ZEROS_DC_422);

/// Bits that tell every run but the longest ones.
pub(super) const RUN_BITS: u32 = 3;

/// By the zeros that are left, seven for all larger numbers, less one. The longest runs have no entry.
pub(super) static RUNS: [[Entry; 1 << RUN_BITS]; 7] = {
    let mut tables = [[0; 1 << RUN_BITS]; 7];
    let mut left = 0;
    while left < tables.len() {
        let codes = RUNS_BEFORE[left];
        let mut run = 0;
        while run < codes.len() {
            let (length, bits) = (codes[run].0 as u32, codes[run].1 as usize);
            if length <= RUN_BITS {
                let first = bits << (RUN_BITS - length);
                let mut index = first;
                while index < first + (1 << (RUN_BITS - length)) {
                    tables[left][index] = (run as Entry) << LENGTH_BITS | length as Entry;
                    index += 1;
                }
            }
            run += 1;
        }
        left += 1;
    }
    tables
};
