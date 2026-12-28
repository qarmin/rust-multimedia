//! Tables to look up the codes of macroblocks and vectors.

use super::{
    super::tables::{INTER_MACROBLOCKS, INTRA_MACROBLOCKS, LUMA_PATTERNS, VECTOR_DIFFERENCES},
    block::BlockReader,
    tables,
};
use crate::decoders::common::{
    blocks::bits::CodeTable,
    windows_media::{progressive, table},
};

const DIRECTIONS: [(u8, u8, (bool, bool)); 4] = [
    (0b0, 1, (false, false)),
    (0b10, 2, (true, false)),
    (0b110, 3, (false, true)),
    (0b111, 3, (true, true)),
];

pub(super) struct Tables {
    pub(super) blocks: BlockReader,
    pub(super) intra_patterns: CodeTable<u8>,
    pub(super) macroblocks: CodeTable<u8>,
    pub(super) late_macroblocks: [CodeTable<u8>; 3],
    pub(super) short_macroblocks: CodeTable<u8>,
    pub(super) intra_chroma: CodeTable<u8>,
    /// Those of the standard, for predicted and for intra pictures.
    pub(super) first_macroblocks: [CodeTable<(u8, u8)>; 2],
    pub(super) luma_patterns: CodeTable<u8>,
    /// Whether luma and chroma are predicted from above.
    pub(super) directions: CodeTable<(bool, bool)>,
    /// Horizontal and vertical part, or nothing for the escape.
    pub(super) vectors: [CodeTable<Option<[i8; 2]>>; 2],
    pub(super) components: CodeTable<i8>,
}

impl Tables {
    pub(super) fn new() -> Self {
        let vectors = |set: usize| {
            let [xs, ys] = &tables::DIFFERENCES[set];
            let differences = xs.iter().zip(ys).map(|(&x, &y)| Some([x, y]));
            let codes = tables::VECTORS[set].iter().zip(differences);
            CodeTable::new(
                codes
                    .chain([(&tables::VECTOR_ESCAPES[set], None)])
                    .map(|(&marked, difference)| {
                        let length = marked.ilog2();
                        (marked ^ (1 << length), length as u8, difference)
                    }),
            )
        };
        Self {
            blocks: BlockReader::new(),
            intra_patterns: table(&progressive::INTRA_PATTERNS),
            macroblocks: table(&tables::MACROBLOCKS),
            late_macroblocks: tables::LATE_MACROBLOCKS.each_ref().map(|codes| table(codes)),
            short_macroblocks: table(&tables::SHORT_MACROBLOCKS),
            intra_chroma: table(&tables::INTRA_CHROMA),
            first_macroblocks: [CodeTable::new(INTER_MACROBLOCKS), CodeTable::new(INTRA_MACROBLOCKS)],
            luma_patterns: CodeTable::new(LUMA_PATTERNS),
            directions: CodeTable::new(DIRECTIONS),
            vectors: [vectors(0), vectors(1)],
            components: CodeTable::new(VECTOR_DIFFERENCES),
        }
    }
}
