//! Lookups for the codes of both versions.

use std::sync::LazyLock;

use super::tables::{
    BANDS, COUNTS, LEVELS_BETWEEN, LEVELS_INSIDE, OLD_LEVELS, OLD_QUANTIZERS, OLD_SAMPLES_1_0, OLD_SAMPLES_1_1,
    OLD_SAMPLES_2_0, OLD_SAMPLES_2_1, OLD_SAMPLES_3_0, OLD_SAMPLES_3_1, OLD_SAMPLES_4_0, OLD_SAMPLES_4_1,
    OLD_SAMPLES_5_0, OLD_SAMPLES_5_1, OLD_SAMPLES_6_0, OLD_SAMPLES_6_1, OLD_SAMPLES_7_0, OLD_SAMPLES_7_1, OLD_SHARING,
    PAIRS_7, PAIRS_9, QUANTIZERS_HIGH, QUANTIZERS_LOW, SAMPLES_5_LOUD, SAMPLES_5_QUIET, SAMPLES_6_LOUD,
    SAMPLES_6_QUIET, SAMPLES_7_LOUD, SAMPLES_7_QUIET, SAMPLES_8_LOUD, SAMPLES_8_QUIET, SAMPLES_HIGH, SHARING,
    SHARING_OF_BOTH, TRIPLES_LOUD, TRIPLES_QUIET,
};
use crate::bits::BitReader;

/// Values take 8 bits.
#[derive(Debug)]
pub(super) struct Codebook(crate::huffman::Codebook<8>);

impl Codebook {
    fn new(codes: &[u16]) -> Self {
        Self(crate::huffman::Codebook::new(codes))
    }

    #[inline(always)]
    pub(super) fn read(&self, reader: &mut BitReader<'_>) -> u8 {
        reader.refill();
        self.0.read(reader) as u8
    }

    /// For values that may be negative.
    #[inline(always)]
    pub(super) fn read_signed(&self, reader: &mut BitReader<'_>) -> i32 {
        self.read(reader).cast_signed().into()
    }
}

#[derive(Debug)]
pub(super) struct Books7 {
    pub(super) quantizers: Codebook,
    pub(super) sharing: Codebook,
    pub(super) levels: Codebook,
    /// Two for each quantizer from 1 on, of which a bit chooses one.
    pub(super) samples: [[Codebook; 2]; 7],
}

const OLD_SAMPLES: [[&[u16]; 2]; 7] = [
    [&OLD_SAMPLES_1_0, &OLD_SAMPLES_1_1],
    [&OLD_SAMPLES_2_0, &OLD_SAMPLES_2_1],
    [&OLD_SAMPLES_3_0, &OLD_SAMPLES_3_1],
    [&OLD_SAMPLES_4_0, &OLD_SAMPLES_4_1],
    [&OLD_SAMPLES_5_0, &OLD_SAMPLES_5_1],
    [&OLD_SAMPLES_6_0, &OLD_SAMPLES_6_1],
    [&OLD_SAMPLES_7_0, &OLD_SAMPLES_7_1],
];

impl Books7 {
    pub(super) fn get() -> &'static Self {
        static BOOKS: LazyLock<Books7> = LazyLock::new(|| Books7 {
            quantizers: Codebook::new(&OLD_QUANTIZERS),
            sharing: Codebook::new(&OLD_SHARING),
            levels: Codebook::new(&OLD_LEVELS),
            samples: OLD_SAMPLES.map(|books| books.map(Codebook::new)),
        });
        &BOOKS
    }
}

#[derive(Debug)]
pub(super) struct Books8 {
    pub(super) bands: Codebook,
    /// Behind a quantizer of at most 2, and behind a higher one.
    pub(super) quantizers: [Codebook; 2],
    /// For one channel and for both.
    pub(super) sharing: [Codebook; 2],
    pub(super) levels_inside: Codebook,
    pub(super) levels_between: Codebook,
    pub(super) counts: Codebook,
    /// Behind quiet and behind loud samples, as those for the quantizers from 5 on.
    pub(super) triples: [Codebook; 2],
    /// For the quantizers 3 and 4.
    pub(super) pairs: [Codebook; 2],
    pub(super) samples: [[Codebook; 2]; 4],
    pub(super) high: Codebook,
}

const NEW_SAMPLES: [[&[u16]; 2]; 4] = [
    [&SAMPLES_5_QUIET, &SAMPLES_5_LOUD],
    [&SAMPLES_6_QUIET, &SAMPLES_6_LOUD],
    [&SAMPLES_7_QUIET, &SAMPLES_7_LOUD],
    [&SAMPLES_8_QUIET, &SAMPLES_8_LOUD],
];

impl Books8 {
    pub(super) fn get() -> &'static Self {
        static BOOKS: LazyLock<Books8> = LazyLock::new(|| Books8 {
            bands: Codebook::new(&BANDS),
            quantizers: [Codebook::new(&QUANTIZERS_LOW), Codebook::new(&QUANTIZERS_HIGH)],
            sharing: [Codebook::new(&SHARING), Codebook::new(&SHARING_OF_BOTH)],
            levels_inside: Codebook::new(&LEVELS_INSIDE),
            levels_between: Codebook::new(&LEVELS_BETWEEN),
            counts: Codebook::new(&COUNTS),
            triples: [Codebook::new(&TRIPLES_QUIET), Codebook::new(&TRIPLES_LOUD)],
            pairs: [Codebook::new(&PAIRS_7), Codebook::new(&PAIRS_9)],
            samples: NEW_SAMPLES.map(|books| books.map(Codebook::new)),
            high: Codebook::new(&SAMPLES_HIGH),
        });
        &BOOKS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_codes_are_found() {
        let single: [&[u16]; 16] = [
            &OLD_QUANTIZERS,
            &OLD_SHARING,
            &OLD_LEVELS,
            &BANDS,
            &QUANTIZERS_LOW,
            &QUANTIZERS_HIGH,
            &SHARING,
            &SHARING_OF_BOTH,
            &LEVELS_INSIDE,
            &LEVELS_BETWEEN,
            &COUNTS,
            &TRIPLES_QUIET,
            &TRIPLES_LOUD,
            &PAIRS_7,
            &PAIRS_9,
            &SAMPLES_HIGH,
        ];
        let paired = OLD_SAMPLES.into_iter().chain(NEW_SAMPLES).flatten();
        for codes in single.into_iter().chain(paired) {
            crate::huffman::Codebook::<8>::assert_complete(codes);
        }
    }
}
