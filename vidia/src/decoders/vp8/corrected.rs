//! Single wrong bits of a frame put right.

use std::rc::Rc;

use super::{
    PARTITION_SIZE_BYTES,
    header::{Context, FrameHeader, FrameTag},
    modes::{Macroblock, Neighbours, Place},
    residual::{EdgeContext, Residual},
    split_partitions,
    stand_in::{HABIT_STRENGTH, State},
};
use crate::decoders::common::{
    tally::{Mark, Tally},
    wrong_bit::{self, Units},
};

/// Decisions that may be read for a single bit. All frames up to the next key frame depend on that one.
const MAX_BIT_DECISIONS: usize = 1 << 23;
const MAX_KEY_BIT_DECISIONS: usize = 1 << 25;
const MAX_BITS: usize = 64;

/// The data of a frame that is coded for itself. Coefficients cannot be read without the modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    /// The header is in front of them.
    Modes,
    Tokens(usize),
}

/// What stands in front of the macroblocks.
struct Beginning {
    context: Context,
    header: FrameHeader,
}

/// What is known of the macroblocks around the next one.
#[derive(Clone)]
struct Around {
    /// The next one. The header counts as one in front of the first.
    index: usize,
    beginning: Option<Rc<Beginning>>,
    above_row: Vec<Macroblock>,
    above_contexts: Vec<EdgeContext>,
    left: Macroblock,
    above_left: Macroblock,
    left_context: EdgeContext,
}

/// The header and the macroblocks of a frame.
struct Macroblocks<'a> {
    state: &'a State,
    tag: FrameTag,
    tokens: &'a [u8],
    part: Part,
    place: Place,
    around: Around,
    modes: Tally,
    partitions: Vec<Tally>,
    residual: Residual,
}

struct MacroblockMark {
    around: Around,
    modes: Mark,
    partitions: Vec<Mark>,
}

impl<'a> Macroblocks<'a> {
    fn new(state: &'a State, tag: FrameTag, rest: &'a [u8], part: Part) -> Self {
        let (first, tokens) = rest.split_at_checked(tag.first_partition).unwrap_or((rest, &[]));
        let place = state.place(&tag);
        Self {
            state,
            tag,
            tokens,
            part,
            place,
            around: Around {
                index: 0,
                beginning: None,
                above_row: vec![Macroblock::default(); place.columns],
                above_contexts: vec![EdgeContext::default(); place.columns],
                left: Macroblock::default(),
                above_left: Macroblock::default(),
                left_context: EdgeContext::default(),
            },
            modes: Tally::new(first, HABIT_STRENGTH),
            partitions: Vec::new(),
            residual: Residual::EMPTY,
        }
    }

    fn read_header(&mut self) -> Option<()> {
        let mut context = self.state.context.clone();
        let header = context.read_header(&mut self.modes, self.tag.is_key);
        header.skip_probability?;
        self.partitions = split_partitions(self.tokens, header.partitions)
            .0
            .into_iter()
            .map(|data| Tally::new(data, HABIT_STRENGTH))
            .collect();
        self.around.beginning = Some(Rc::new(Beginning { context, header }));
        Some(())
    }

    fn read_macroblock(&mut self, beginning: &Beginning) -> bool {
        let Beginning { context, header } = beginning;
        let around = &mut self.around;
        if self.part != Part::Modes {
            self.modes.silence();
        }
        let (row, column) = (around.index / self.place.columns, around.index % self.place.columns);
        if column == 0 {
            around.left = Macroblock::default();
            around.above_left = Macroblock::default();
            around.left_context = EdgeContext::default();
        }
        let Some(tokens) = self.partitions.get_mut(row % header.partitions) else {
            return false;
        };
        let old_segment = if self.tag.is_key {
            None
        } else {
            self.state.segments.get(around.index)
        };
        let above = around.above_row[column];
        let block = Macroblock::read(
            &mut self.modes,
            context,
            header,
            self.tag.is_key,
            old_segment.copied().unwrap_or(0),
            &Neighbours {
                above: &above,
                left: &around.left,
                above_left: &around.above_left,
            },
            Place {
                column,
                row,
                ..self.place
            },
        );
        if self.part == Part::Modes {
            if self.modes.evidence.is_against {
                return false;
            }
            tokens.try_for(&self.modes);
        } else if self.part != Part::Tokens(row % header.partitions) {
            tokens.silence();
        }
        let has_second_luma = block.has_second_luma_transform();
        if block.skip {
            around.above_contexts[column].clear(has_second_luma);
            around.left_context.clear(has_second_luma);
        } else {
            self.residual.read_portable(
                tokens,
                &context.entropy.tokens,
                &header.quantizers[usize::from(block.segment)],
                has_second_luma,
                &mut around.above_contexts[column],
                &mut around.left_context,
            );
        }
        around.above_left = above;
        around.left = block;
        around.above_row[column] = block;
        if self.part != Part::Modes {
            return true;
        }
        self.modes.add_evidence(tokens.take_evidence());
        tokens.is_within_data()
    }
}

impl Units for Macroblocks<'_> {
    type Mark = MacroblockMark;

    fn bits(&mut self) -> &mut Tally {
        match self.part {
            Part::Modes => &mut self.modes,
            Part::Tokens(part) => &mut self.partitions[part],
        }
    }

    fn mark(&self) -> MacroblockMark {
        MacroblockMark {
            around: self.around.clone(),
            modes: self.modes.mark(),
            partitions: self.partitions.iter().map(Tally::mark).collect(),
        }
    }

    fn return_to(&mut self, mark: &MacroblockMark) {
        self.around.clone_from(&mark.around);
        self.modes.return_to(&mark.modes);
        for (partition, mark) in self.partitions.iter_mut().zip(&mark.partitions) {
            partition.return_to(mark);
        }
    }

    fn has_more(&self) -> bool {
        self.around.index < self.place.count()
    }

    fn next(&mut self) -> bool {
        let Some(beginning) = self.around.beginning.clone() else {
            return self.read_header().is_some();
        };
        let is_right = self.read_macroblock(&beginning);
        self.around.index += 1;
        is_right
    }
}

/// Where a part of a frame goes wrong.
#[derive(Debug, Clone, Copy)]
pub(super) struct Fault {
    /// Number of the macroblock.
    pub(super) index: usize,
    pub(super) part: Part,
}

impl State {
    /// The data of a frame behind its tag without the wrong bits that can be found. `faults` tells for the data where the first one can
    /// be, `left` counts down how many decisions may be read without finding one.
    pub(super) fn corrected(
        &self,
        tag: FrameTag,
        rest: &[u8],
        faults: impl Fn(&[u8]) -> Vec<Fault>,
        left: &mut usize,
    ) -> Option<Vec<u8>> {
        let mut data = rest.to_vec();
        let mut last = None;
        for _ in 0..MAX_BITS {
            let found = faults(&data).into_iter().find_map(|fault| {
                // a change behind which the fault is no later was none for the better
                let is_later = last.is_none_or(|last| fault.index > last);
                let (at, part) = is_later.then(|| self.corrected_part(tag, &data, fault.part, left))??;
                Some((fault.index, at, part))
            });
            let Some((index, at, part)) = found else {
                break;
            };
            data.get_mut(at..at + part.len())?.copy_from_slice(&part);
            last = Some(index);
        }
        last.is_some().then_some(data)
    }

    /// The data of a part without its first wrong bit and where it begins.
    fn corrected_part(&self, tag: FrameTag, rest: &[u8], part: Part, left: &mut usize) -> Option<(usize, Vec<u8>)> {
        let mut units = Macroblocks::new(self, tag, rest, part);
        let start = match part {
            Part::Modes => 0,
            Part::Tokens(part) => {
                units.next().then_some(())?;
                let (partitions, _) = split_partitions(units.tokens, units.partitions.len());
                let before = partitions
                    .iter()
                    .take(part)
                    .map(|partition| partition.len())
                    .sum::<usize>();
                tag.first_partition + (partitions.len() - 1) * PARTITION_SIZE_BYTES + before
            }
        };
        let decisions = if tag.is_key {
            MAX_KEY_BIT_DECISIONS
        } else {
            MAX_BIT_DECISIONS
        };
        let corrected = wrong_bit::corrected(&mut units, 1, decisions, left)?;
        Some((start, corrected.data))
    }
}

#[cfg(all(test, feature = "containers"))]
mod tests {
    use crate::{
        Limits,
        decoders::{common::damaging::assert_wrong_bits_are_found, vp8::Vp8Decoder},
    };

    #[test]
    fn wrong_bits_are_found() {
        let names = [
            "vp8/good.webm",
            "vp8/partitions.mkv",
            "vp8/alt_ref.webm",
            "vp8/odd_size.webm",
        ];
        assert_wrong_bits_are_found(&names, || Vp8Decoder::new(Limits::default()));
    }
}
