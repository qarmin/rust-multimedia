//! Single wrong bits of a frame put right.

use super::{
    adaptation::Counts,
    block::{BlockSize, Partition, SUPERBLOCK},
    header::FrameHeader,
    parser::{AboveContexts, LeftContexts, Place},
    probabilities::Probabilities,
    residual::{BlockProbabilities, Coefficients, Extent, Target},
    tile::TileDecoder,
    tile_bits::TileBits,
};
use crate::decoders::common::{
    bool_decoder::Decisions,
    tally::{Mark, Tally},
    wrong_bit::{self, Corrected, Units},
};

/// Decisions that may be read for a single bit.
const MAX_BIT_DECISIONS: usize = 1 << 25;
/// The same in frames that others up to the next key frame depend on.
const MAX_KEY_BIT_DECISIONS: usize = 1 << 26;
const MAX_BITS: usize = 64;
const HABIT_STRENGTH: f32 = 1.0;

impl TileBits for Tally {
    fn coefficients(
        &mut self,
        coefficients: &mut Coefficients,
        probabilities: &BlockProbabilities,
        counts: &mut Counts,
        target: &Target,
        context: usize,
    ) -> Extent {
        coefficients.read_portable(self, probabilities, counts, target, context)
    }
}

/// What comes next in a tile.
#[derive(Clone, Copy)]
enum Step {
    Area(Place, BlockSize),
    Block(Place, BlockSize),
    /// Tells those behind an area with what blocks it was divided into.
    End(Place, BlockSize, BlockSize),
}

/// The blocks of a tile. Superblocks are too large to begin with one again for every bit.
struct Blocks<'a> {
    decoder: TileDecoder<'a, u8, Tally>,
    /// The next superblock.
    next: Place,
    /// Behind the last row.
    end: usize,
    /// What is left of the one before, the next one last.
    steps: Vec<Step>,
}

struct BlockMark {
    next: Place,
    steps: Vec<Step>,
    above: AboveContexts,
    left: LeftContexts,
    bits: Mark,
}

impl Blocks<'_> {
    /// Puts the parts of an area in front of what is left.
    fn divide(&mut self, place: Place, size: BlockSize) {
        let parser = &mut self.decoder.parser;
        let (rows, columns) = (parser.frame.rows, parser.frame.columns);
        if place.row >= rows || place.column >= columns {
            return;
        }
        let partition = parser.read_partition(place, size);
        let divided = size.divided(partition);
        let half = size.columns() / 2;
        let at = |[row, column]: [usize; 2]| Place {
            row: place.row + row * half,
            column: place.column + column * half,
        };
        if size == BlockSize::B8x8 || partition != Partition::Split {
            self.steps.push(Step::End(place, size, divided));
        }
        let parts: &[[usize; 2]] = match partition {
            _ if divided.is_below_8x8() => &[[0, 0]],
            Partition::None => &[[0, 0]],
            Partition::Horizontal => &[[1, 0], [0, 0]],
            Partition::Vertical => &[[0, 1], [0, 0]],
            Partition::Split => &[[1, 1], [1, 0], [0, 1], [0, 0]],
        };
        let is_split = partition == Partition::Split && !divided.is_below_8x8();
        for part in parts.iter().copied().map(at) {
            if is_split {
                self.steps.push(Step::Area(part, divided));
            } else if part.row < rows && part.column < columns {
                self.steps.push(Step::Block(part, divided));
            }
        }
    }

    fn next_superblock(&mut self) {
        let parser = &mut self.decoder.parser;
        if self.next.column == parser.columns.start {
            parser.left = LeftContexts::default();
        }
        self.steps.push(Step::Area(self.next, BlockSize::B64x64));
        self.next.column += SUPERBLOCK;
        if self.next.column >= parser.columns.end {
            self.next = Place {
                row: self.next.row + SUPERBLOCK,
                column: parser.columns.start,
            };
        }
    }
}

impl Units for Blocks<'_> {
    type Mark = BlockMark;

    fn bits(&mut self) -> &mut Tally {
        &mut self.decoder.parser.bits
    }

    fn mark(&self) -> BlockMark {
        let parser = &self.decoder.parser;
        BlockMark {
            next: self.next,
            steps: self.steps.clone(),
            above: parser.above.clone(),
            left: parser.left.clone(),
            bits: parser.bits.mark(),
        }
    }

    fn return_to(&mut self, mark: &BlockMark) {
        let parser = &mut self.decoder.parser;
        self.next = mark.next;
        self.steps.clone_from(&mark.steps);
        parser.above.clone_from(&mark.above);
        parser.left.clone_from(&mark.left);
        parser.bits.return_to(&mark.bits);
        parser.fault = None;
    }

    fn has_more(&self) -> bool {
        self.next.row < self.end || !self.steps.is_empty()
    }

    fn next(&mut self) -> bool {
        loop {
            match self.steps.pop() {
                Some(Step::Area(place, size)) => self.divide(place, size),
                Some(Step::End(place, size, divided)) => {
                    self.decoder.parser.set_partition_context(place, size, divided);
                }
                Some(Step::Block(place, size)) => {
                    self.decoder.decode_block(place, size);
                    return self.decoder.parser.fault.is_none();
                }
                None if self.next.row < self.end => self.next_superblock(),
                None => return true,
            }
        }
    }
}

/// The compressed header, which is a single unit.
struct Updates<'a> {
    header: &'a FrameHeader,
    /// In front of the frame.
    probabilities: &'a Probabilities,
    bits: Tally,
    is_read: bool,
}

impl Units for Updates<'_> {
    type Mark = Mark;

    fn bits(&mut self) -> &mut Tally {
        &mut self.bits
    }

    fn mark(&self) -> Mark {
        self.bits.mark()
    }

    fn return_to(&mut self, mark: &Mark) {
        self.bits.return_to(mark);
        self.is_read = false;
    }

    fn has_more(&self) -> bool {
        !self.is_read
    }

    fn next(&mut self) -> bool {
        self.probabilities.clone().read_updates(&mut self.bits, self.header);
        self.is_read = true;
        true
    }
}

/// The compressed header without its wrong bits, when all of them are found.
pub(super) fn corrected_updates(
    header: &FrameHeader,
    probabilities: &Probabilities,
    data: &[u8],
    decisions: &mut usize,
) -> Option<Vec<u8>> {
    let mut units = Updates {
        header,
        probabilities,
        bits: tally(data),
        is_read: false,
    };
    search(&mut units, MAX_BIT_DECISIONS, decisions)
        .filter(|corrected| corrected.is_whole)
        .map(|corrected| corrected.data)
}

/// The data of a tile without the wrong bits that can be found. `rows` are its rows, `decisions` counts down how many may be read.
pub(super) fn corrected_tile(
    decoder: TileDecoder<'_, u8, Tally>,
    rows: &std::ops::Range<usize>,
    decisions: &mut usize,
) -> Option<Vec<u8>> {
    let per_bit = if decoder.parser.frame.header.is_intra() {
        MAX_KEY_BIT_DECISIONS
    } else {
        MAX_BIT_DECISIONS
    };
    let mut units = Blocks {
        steps: Vec::new(),
        next: Place {
            row: rows.start,
            column: decoder.parser.columns.start,
        },
        end: rows.end,
        decoder,
    };
    search(&mut units, per_bit, decisions).map(|corrected| corrected.data)
}

/// Searches behind the marker, which is the first bit.
fn search(units: &mut impl Units, per_bit: usize, decisions: &mut usize) -> Option<Corrected> {
    if units.bits().flag() {
        return None;
    }
    wrong_bit::corrected(units, MAX_BITS, per_bit, decisions)
}

/// The bits of a tile.
pub(super) fn tally(data: &[u8]) -> Tally {
    Tally::new(data, HABIT_STRENGTH)
}

#[cfg(all(test, feature = "containers"))]
mod tests {
    use crate::{
        Limits,
        decoders::{common::damaging::assert_wrong_bits_are_found, vp9::Vp9Decoder},
    };

    #[test]
    fn wrong_bits_are_found() {
        let names = [
            "vp9/profile0.webm",
            "vp9/alt_ref.webm",
            "vp9/resilient.webm",
            "vp9/tiles.webm",
        ];
        assert_wrong_bits_are_found(&names, || Vp9Decoder::new(Limits::default()));
    }
}
