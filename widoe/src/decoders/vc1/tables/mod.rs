//! Code tables and scans, taken from the standard by a script that checked every code for being complete and every scan
//! for reaching each place once.

pub(super) mod interlaced;
pub(crate) mod scan;

use super::transform::Transform;
use crate::decoders::common::blocks::bits::CodeTable;
pub(super) use crate::decoders::common::windows_media::{CoefficientTable, coefficients, progressive, table};

fn tables<const COUNT: usize, const CODES: usize>(codes: &[[u32; CODES]; COUNT]) -> [CodeTable<u8>; COUNT] {
    codes.each_ref().map(|codes| table(codes))
}

/// The first of two parts of a block that is divided in one direction.
const FIRST: u8 = 0b10;
const SECOND: u8 = 0b01;
const BOTH: u8 = 0b11;
/// The pattern of the parts follows, or there is only one.
const UNKNOWN: u8 = 0;

use Transform::{Columns as C, Quarters as Q, Rows as R, Whole as W};

type Choices<const COUNT: usize> = [(u32, Transform, u8); COUNT];

/// Transforms of a macroblock and patterns of its first block, by the size of the quantizer. The first half of each table
/// leaves the transform of the other blocks to them. Codes as in the other tables.
const MACROBLOCK_TRANSFORMS: [Choices<16>; 3] = [
    [
        (0b111, W, UNKNOWN),
        (0b110_1110, R, SECOND),
        (0b1101_1111, R, FIRST),
        (0b100, R, BOTH),
        (0b11_0110, C, SECOND),
        (0b11_0101, C, FIRST),
        (0b101, C, BOTH),
        (0b1100, Q, UNKNOWN),
        (0b11_0100, W, UNKNOWN),
        (0b110_1111_0001, R, SECOND),
        (0b11_0111_1001, R, FIRST),
        (0b11_0111_1011, R, BOTH),
        (0b1_1011_1100_0000, C, SECOND),
        (0b1_1011_1100_0001, C, FIRST),
        (0b1101_1110_0001, C, BOTH),
        (0b11_0111_1010, Q, UNKNOWN),
    ],
    [
        (0b1110, W, UNKNOWN),
        (0b1_0110, R, SECOND),
        (0b1_0011, R, FIRST),
        (0b1_0111, R, BOTH),
        (0b1_1111, C, SECOND),
        (0b1_1110, C, FIRST),
        (0b1000, C, BOTH),
        (0b1010, Q, UNKNOWN),
        (0b110, W, UNKNOWN),
        (0b1001_0100, R, SECOND),
        (0b1001_0001, R, FIRST),
        (0b100_1011, R, BOTH),
        (0b100_1001, C, SECOND),
        (0b1_0010_0001, C, FIRST),
        (0b1001_0101, C, BOTH),
        (0b1_0010_0000, Q, UNKNOWN),
    ],
    [
        (0b1110, W, UNKNOWN),
        (0b1000, R, SECOND),
        (0b1_1110, R, FIRST),
        (0b10_0101, R, BOTH),
        (0b1010, C, SECOND),
        (0b1011, C, FIRST),
        (0b1_0011, C, BOTH),
        (0b1_1111, Q, UNKNOWN),
        (0b110, W, UNKNOWN),
        (0b100_1000_0001, R, SECOND),
        (0b1_0010_0001, R, FIRST),
        (0b100_1001, R, BOTH),
        (0b1001_0000_0001, C, SECOND),
        (0b10_0100_0001, C, FIRST),
        (0b1001_0001, C, BOTH),
        (0b1001_0000_0000, Q, UNKNOWN),
    ],
];

/// Transforms of a single block and patterns of its parts.
const BLOCK_TRANSFORMS: [Choices<8>; 3] = [
    [
        (0b100, R, BOTH),
        (0b101, C, BOTH),
        (0b111, W, UNKNOWN),
        (0b1101, Q, UNKNOWN),
        (0b11_0000, R, FIRST),
        (0b11_0001, R, SECOND),
        (0b11_0010, C, SECOND),
        (0b11_0011, C, FIRST),
    ],
    [
        (0b111, W, UNKNOWN),
        (0b1000, C, SECOND),
        (0b1001, C, FIRST),
        (0b1010, Q, UNKNOWN),
        (0b1011, R, BOTH),
        (0b1101, C, BOTH),
        (0b1_1000, R, SECOND),
        (0b1_1001, R, FIRST),
    ],
    [
        (0b101, W, UNKNOWN),
        (0b1000, C, BOTH),
        (0b1001, Q, UNKNOWN),
        (0b1100, R, SECOND),
        (0b1110, C, SECOND),
        (0b1111, C, FIRST),
        (0b1_1010, R, BOTH),
        (0b1_1011, R, FIRST),
    ],
];

/// Which quarters of a block are coded, by the pattern from 1 on.
const QUARTER_PATTERNS: [[u32; 15]; 3] = [
    [
        0b10_1110, 0b10_1100, 0b10_0111, 0b10_1011, 0b10_1001, 0b101_1010, 0b1_0010, 0b10_1010, 0b101_1011, 0b10_1000,
        0b1_0000, 0b10_0110, 0b1_0001, 0b10_1111, 0b11,
    ],
    [
        0b1_1110, 0b1000, 0b1_1000, 0b1_1111, 0b1_1010, 0b10_0100, 0b11_0111, 0b1_1101, 0b10_0101, 0b1_1001, 0b11_1001,
        0b1_0011, 0b11_1000, 0b11_0110, 0b101,
    ],
    [
        0b1101, 0b1110, 0b1_0010, 0b1010, 0b1_1000, 0b10_0000, 0b11_1100, 0b1011, 0b10_0001, 0b1_0011, 0b11_1101,
        0b1_0001, 0b11_0011, 0b11_0010, 0b1_1111,
    ],
];

/// Which of six macroblocks of a bitplane are marked.
const SIX_SYMBOLS: [(u8, u32); 7] = [
    (0, 0b11),
    (1, 0b1_0010),
    (2, 0b1_0011),
    (4, 0b1_0100),
    (8, 0b1_0101),
    (16, 0b1_0110),
    (32, 0b1_0111),
];
/// Pairs among six, in the order of their codes.
const PAIRS: [u8; 15] = [3, 5, 6, 9, 10, 12, 17, 18, 20, 24, 33, 34, 36, 40, 48];

const SIX_MASK: u8 = 0b11_1111;
/// In front of a code for all but the marked ones.
const MOST: u32 = 0b0_0011;
/// In front of five bits for three marked ones.
const HALF: u32 = 0b0_0010;
const ESCAPE_BITS: u32 = 5;

/// What the transform of a macroblock or a block says.
#[derive(Clone, Copy, Default)]
pub(super) struct TransformChoice {
    pub(super) transform: Transform,
    /// Which of two parts are coded, the first in the higher bit; zero for other transforms.
    pub(super) parts: u8,
    /// Every other block has a choice of its own.
    pub(super) is_per_block: bool,
}

fn choices<const COUNT: usize>(codes: &Choices<COUNT>, per_block: usize) -> CodeTable<TransformChoice> {
    CodeTable::new(codes.iter().enumerate().map(|(index, &(marked, transform, parts))| {
        let choice = TransformChoice {
            transform,
            parts,
            is_per_block: index < per_block,
        };
        let length = marked.ilog2();
        (marked ^ (1 << length), length as u8, choice)
    }))
}

/// Codes of six bits of a bitplane.
fn six_symbols() -> CodeTable<u8> {
    let few = SIX_SYMBOLS.iter().map(|&(symbols, marked)| {
        let length = marked.ilog2();
        (symbols, marked ^ (1 << length), length)
    });
    let pairs = PAIRS.iter().zip(0_u32..).map(|(&symbols, code)| (symbols, code, 8));
    let few: Vec<_> = few.chain(pairs).collect();
    let most = few
        .iter()
        .map(|&(symbols, code, length)| (symbols ^ SIX_MASK, MOST << length | code, length + ESCAPE_BITS));
    let halves = (0..=SIX_MASK).filter(|symbols| symbols.count_ones() == 3);
    // the last one is left out as it follows from the others
    let half_code = |symbols: u8| u32::from(symbols & 0b1_1111);
    let halves = halves.map(|symbols| (symbols, HALF << ESCAPE_BITS | half_code(symbols), 2 * ESCAPE_BITS));
    CodeTable::new(
        few.iter()
            .copied()
            .chain(most)
            .chain(halves)
            .map(|(symbols, code, length)| (code, length as u8, symbols)),
    )
}

/// All tables ready for looking up.
pub(super) struct Tables {
    pub(super) intra_pattern: CodeTable<u8>,
    pub(super) inter_patterns: [CodeTable<u8>; 4],
    pub(super) dc_luma: [CodeTable<u8>; 2],
    pub(super) dc_chroma: [CodeTable<u8>; 2],
    /// Four sets for intra luma and four for everything else, by the size of the quantizer and the motion.
    pub(super) coefficients: [CoefficientTable; 8],
    pub(super) motion: [CodeTable<u8>; 4],
    pub(super) macroblock_transforms: [CodeTable<TransformChoice>; 3],
    pub(super) block_transforms: [CodeTable<TransformChoice>; 3],
    pub(super) quarter_patterns: [CodeTable<u8>; 3],
    pub(super) six_symbols: CodeTable<u8>,
    pub(super) interlaced: InterlacedTables,
}

pub(super) struct InterlacedTables {
    pub(super) four_vectors: [CodeTable<u8>; 4],
    pub(super) two_vectors: [CodeTable<u8>; 4],
    pub(super) patterns: [CodeTable<u8>; 8],
    pub(super) one_field_motion: [CodeTable<u8>; 4],
    pub(super) two_field_motion: [CodeTable<u8>; 8],
    pub(super) mixed_field_modes: [CodeTable<u8>; 8],
    pub(super) field_modes: [CodeTable<u8>; 8],
    pub(super) four_vector_frame_modes: [CodeTable<u8>; 4],
    pub(super) frame_modes: [CodeTable<u8>; 4],
}

impl Tables {
    pub(super) fn new() -> Self {
        let sets = [
            &coefficients::HIGH_RATE_INTRA,
            &coefficients::HIGH_MOTION_INTRA,
            &coefficients::MID_RATE_INTRA,
            &coefficients::LOW_MOTION_INTRA,
            &coefficients::HIGH_RATE_INTER,
            &coefficients::HIGH_MOTION_INTER,
            &coefficients::MID_RATE_INTER,
            &coefficients::LOW_MOTION_INTER,
        ];
        Self {
            intra_pattern: table(&progressive::INTRA_PATTERNS),
            inter_patterns: tables(&progressive::INTER_PATTERNS),
            dc_luma: tables(&progressive::DC_LUMA),
            dc_chroma: tables(&progressive::DC_CHROMA),
            coefficients: sets.map(CoefficientTable::new),
            motion: tables(&progressive::MOTION),
            macroblock_transforms: MACROBLOCK_TRANSFORMS
                .each_ref()
                .map(|codes| choices(codes, codes.len() / 2)),
            block_transforms: BLOCK_TRANSFORMS.each_ref().map(|codes| choices(codes, codes.len())),
            quarter_patterns: tables(&QUARTER_PATTERNS),
            six_symbols: six_symbols(),
            interlaced: InterlacedTables {
                four_vectors: tables(&interlaced::FOUR_VECTORS),
                two_vectors: tables(&interlaced::TWO_VECTORS),
                patterns: tables(&interlaced::INTERLACED_PATTERNS),
                one_field_motion: tables(&interlaced::ONE_FIELD_MOTION),
                two_field_motion: tables(&interlaced::TWO_FIELD_MOTION),
                mixed_field_modes: tables(&interlaced::MIXED_FIELD_MODES),
                field_modes: tables(&interlaced::FIELD_MODES),
                four_vector_frame_modes: tables(&interlaced::FOUR_VECTOR_FRAME_MODES),
                frame_modes: tables(&interlaced::FRAME_MODES),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every code of a complete table takes its share of all bits.
    fn assert_complete(marked: impl Iterator<Item = u32>) {
        let shares: u64 = marked.map(|marked| 1 << (32 - marked.ilog2())).sum();
        assert_eq!(shares, 1 << 32);
    }

    #[test]
    fn typed_tables_are_complete() {
        for codes in &MACROBLOCK_TRANSFORMS {
            assert_complete(codes.iter().map(|&(marked, ..)| marked));
        }
        for codes in &BLOCK_TRANSFORMS {
            assert_complete(codes.iter().map(|&(marked, ..)| marked));
        }
        for codes in &QUARTER_PATTERNS {
            assert_complete(codes.iter().copied());
        }
    }
}
