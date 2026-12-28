//! Codes of the coefficients: SMPTE ST 314 table 25.

use std::sync::LazyLock;

/// Code with its length, both without the sign; run and amplitude.
type Code = (u16, u32, u8, u8);

const END: u16 = 0b0110;
const END_LENGTH: u32 = 4;

/// Those without a rule.
const CODES: [Code; 87] = [
    (0b00, 2, 0, 1),
    (0b010, 3, 0, 2),
    (0b0111, 4, 1, 1),
    (0b1000, 4, 0, 3),
    (0b1001, 4, 0, 4),
    (0b10100, 5, 2, 1),
    (0b10101, 5, 1, 2),
    (0b10110, 5, 0, 5),
    (0b10111, 5, 0, 6),
    (0b11_0000, 6, 3, 1),
    (0b11_0001, 6, 4, 1),
    (0b11_0010, 6, 0, 7),
    (0b11_0011, 6, 0, 8),
    (0b110_1000, 7, 5, 1),
    (0b110_1001, 7, 6, 1),
    (0b110_1010, 7, 2, 2),
    (0b110_1011, 7, 1, 3),
    (0b110_1100, 7, 1, 4),
    (0b110_1101, 7, 0, 9),
    (0b110_1110, 7, 0, 10),
    (0b110_1111, 7, 0, 11),
    (0b1110_0000, 8, 7, 1),
    (0b1110_0001, 8, 8, 1),
    (0b1110_0010, 8, 9, 1),
    (0b1110_0011, 8, 10, 1),
    (0b1110_0100, 8, 3, 2),
    (0b1110_0101, 8, 4, 2),
    (0b1110_0110, 8, 2, 3),
    (0b1110_0111, 8, 1, 5),
    (0b1110_1000, 8, 1, 6),
    (0b1110_1001, 8, 1, 7),
    (0b1110_1010, 8, 0, 12),
    (0b1110_1011, 8, 0, 13),
    (0b1110_1100, 8, 0, 14),
    (0b1110_1101, 8, 0, 15),
    (0b1110_1110, 8, 0, 16),
    (0b1110_1111, 8, 0, 17),
    (0b1_1110_0000, 9, 11, 1),
    (0b1_1110_0001, 9, 12, 1),
    (0b1_1110_0010, 9, 13, 1),
    (0b1_1110_0011, 9, 14, 1),
    (0b1_1110_0100, 9, 5, 2),
    (0b1_1110_0101, 9, 6, 2),
    (0b1_1110_0110, 9, 3, 3),
    (0b1_1110_0111, 9, 4, 3),
    (0b1_1110_1000, 9, 2, 4),
    (0b1_1110_1001, 9, 2, 5),
    (0b1_1110_1010, 9, 1, 8),
    (0b1_1110_1011, 9, 0, 18),
    (0b1_1110_1100, 9, 0, 19),
    (0b1_1110_1101, 9, 0, 20),
    (0b1_1110_1110, 9, 0, 21),
    (0b1_1110_1111, 9, 0, 22),
    (0b11_1110_0000, 10, 5, 3),
    (0b11_1110_0001, 10, 3, 4),
    (0b11_1110_0010, 10, 3, 5),
    (0b11_1110_0011, 10, 2, 6),
    (0b11_1110_0100, 10, 1, 9),
    (0b11_1110_0101, 10, 1, 10),
    (0b11_1110_0110, 10, 1, 11),
    (0b111_1100_1110, 11, 0, 0),
    (0b111_1100_1111, 11, 1, 0),
    (0b111_1101_0000, 11, 6, 3),
    (0b111_1101_0001, 11, 4, 4),
    (0b111_1101_0010, 11, 3, 6),
    (0b111_1101_0011, 11, 1, 12),
    (0b111_1101_0100, 11, 1, 13),
    (0b111_1101_0101, 11, 1, 14),
    (0b1111_1010_1100, 12, 2, 0),
    (0b1111_1010_1101, 12, 3, 0),
    (0b1111_1010_1110, 12, 4, 0),
    (0b1111_1010_1111, 12, 5, 0),
    (0b1111_1011_0000, 12, 7, 2),
    (0b1111_1011_0001, 12, 8, 2),
    (0b1111_1011_0010, 12, 9, 2),
    (0b1111_1011_0011, 12, 10, 2),
    (0b1111_1011_0100, 12, 7, 3),
    (0b1111_1011_0101, 12, 8, 3),
    (0b1111_1011_0110, 12, 4, 5),
    (0b1111_1011_0111, 12, 3, 7),
    (0b1111_1011_1000, 12, 2, 7),
    (0b1111_1011_1001, 12, 2, 8),
    (0b1111_1011_1010, 12, 2, 9),
    (0b1111_1011_1011, 12, 2, 10),
    (0b1111_1011_1100, 12, 2, 11),
    (0b1111_1011_1101, 12, 1, 15),
    (0b1111_1011_1110, 12, 1, 16),
];
const LAST_CODE: Code = (0b1111_1011_1111, 12, 1, 17);

/// Zeros without an amplitude behind them: a prefix and their number.
const ZEROS: (u16, u32) = (0b111_1110, 7);
const ZEROS_BITS: u32 = 6;
const LONGEST_RUN: u16 = 61;
const LISTED_RUNS: u16 = 6;
/// Any amplitude without a zero in front: a prefix and the amplitude.
const AMPLITUDE: (u16, u32) = (0b111_1111, 7);
const AMPLITUDE_BITS: u32 = 8;

/// With the sign.
pub(crate) const LONGEST: u32 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Meaning {
    /// So many zeros and behind them a level, which may be zero as well.
    Level {
        run: u8,
        level: i16,
    },
    End,
    /// No code begins like this.
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) meaning: Meaning,
    pub(crate) length: u8,
}

const INVALID: Entry = Entry {
    meaning: Meaning::Invalid,
    length: LONGEST as u8,
};

/// Codes that begin with other than four ones have at most so many bits.
const SHORT_BITS: u32 = 9;
const ONES: u32 = 4;
const LONG_BITS: u32 = LONGEST - ONES;

pub(crate) struct Codes {
    short: [Entry; 1 << SHORT_BITS],
    /// By what follows the four ones.
    long: Vec<Entry>,
}

impl Codes {
    pub(crate) fn get() -> &'static Self {
        static CODES: LazyLock<Codes> = LazyLock::new(Codes::new);
        &CODES
    }

    fn new() -> Self {
        let mut codes = Self {
            short: [INVALID; 1 << SHORT_BITS],
            long: vec![INVALID; 1 << LONG_BITS],
        };
        codes.add(END, END_LENGTH, Meaning::End);
        for (code, length, run, amplitude) in CODES.into_iter().chain([LAST_CODE]) {
            codes.add_level(code, length, run, amplitude);
        }
        for run in LISTED_RUNS..=LONGEST_RUN {
            codes.add_level(ZEROS.0 << ZEROS_BITS | run, ZEROS.1 + ZEROS_BITS, run as u8, 0);
        }
        // the smaller ones have codes of their own, but nothing forbids to write them like this
        for amplitude in 0..=u8::MAX {
            let code = AMPLITUDE.0 << AMPLITUDE_BITS | u16::from(amplitude);
            codes.add_level(code, AMPLITUDE.1 + AMPLITUDE_BITS, 0, amplitude);
        }
        codes
    }

    fn add_level(&mut self, code: u16, length: u32, run: u8, amplitude: u8) {
        let level = i16::from(amplitude);
        if level == 0 && length < LONGEST - 1 {
            self.add(code, length, Meaning::Level { run, level });
        } else {
            self.add(code << 1, length + 1, Meaning::Level { run, level });
            self.add(code << 1 | 1, length + 1, Meaning::Level { run, level: -level });
        }
    }

    fn add(&mut self, code: u16, length: u32, meaning: Meaning) {
        let entry = Entry {
            meaning,
            length: length as u8,
        };
        let first = usize::from(code) << (LONGEST - length);
        let range = first..first + (1 << (LONGEST - length));
        let ones = ((1 << ONES) - 1) << LONG_BITS;
        if first >= ones {
            self.long[range.start - ones..range.end - ones].fill(entry);
        } else {
            let drop = LONGEST - SHORT_BITS;
            self.short[range.start >> drop..range.end >> drop].fill(entry);
        }
    }

    /// `bits` are the next [`LONGEST`] ones.
    #[inline]
    pub(crate) fn find(&self, bits: u16) -> Entry {
        const FIRST_LONG: u16 = 0xF000;
        if bits >= FIRST_LONG {
            self.long[usize::from(bits - FIRST_LONG)]
        } else {
            self.short[usize::from(bits >> (LONGEST - SHORT_BITS))]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_beginning_is_a_code_but_those_of_impossible_runs() {
        let codes = Codes::get();
        let invalid: Vec<u16> = (0..=u16::MAX)
            .filter(|&bits| codes.find(bits).meaning == Meaning::Invalid)
            .collect();
        // runs below six, 62 and 63
        assert!(invalid.iter().all(|bits| bits >> 9 == ZEROS.0));
        assert_eq!(invalid.len(), 8 << 3);
    }

    #[test]
    fn codes_have_the_length_of_table_24() {
        let codes = Codes::get();
        let entry = |bits: u16| codes.find(bits);
        assert_eq!(
            entry(0b0010_0000_0000_0000),
            Entry {
                meaning: Meaning::Level { run: 0, level: -1 },
                length: 3
            }
        );
        assert_eq!(entry(0b0110_1111_0000_0000).meaning, Meaning::End);
        assert_eq!(
            entry(0b1111_1111_1111_1110),
            Entry {
                meaning: Meaning::Level { run: 0, level: 255 },
                length: 16
            }
        );
        assert_eq!(
            entry(0b1111_1101_1110_1000),
            Entry {
                meaning: Meaning::Level { run: 61, level: 0 },
                length: 13
            }
        );
    }
}
