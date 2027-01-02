//! Frames that take the place of damaged ones: the part that can be read as it is, and behind it what the picture before shows.
//!
//! No decoder notices where a frame goes wrong, and each shows noise from there on, which stays in all frames up to the next key frame.

use imagia::desync::intact_parts;

use super::{
    PARTITION_SIZE_BYTES,
    bits::{TOLERATED_BYTES, is_plausible_end},
    corrected::{Fault, Part},
    header::{Context, FrameHeader, FrameTag},
    modes::{Macroblock, Neighbours, Place, Reference, read_segment, write_segment},
    residual::{EdgeContext, Residual},
    split_partitions,
};
use crate::decoders::common::{
    StandIn, bool_decoder::Decisions, bool_encoder::BoolEncoder, desync::Copier, interrupt, searches::Searches,
};

/// Measured on frames with single wrong bits, whose probabilities are often those of the frames before.
pub(super) const HABIT_STRENGTH: f32 = 1.4;
/// Evidence with which a frame counts as damaged that may only be followed by other data.
const LEAST_DOUBT: f32 = 8.0;
/// So much in front of the coefficients the modes count as lost first, without which these are noise as well.
const TOGETHER: usize = 16;
/// The evidence tells places apart that are so many rows of macroblocks away from each other.
const ROWS_OF_DOUBT: usize = 2;
/// Behind so many frames in a row that go wrong in this part of them no wrong bits are searched for.
const NO_SEARCH: u8 = 2;
const EARLY: usize = 8;

/// What a frame needs to know of those before it, without their pictures.
#[derive(Clone, Default)]
pub(super) struct State {
    pub(super) context: Context,
    pub(super) segments: Vec<u8>,
    pub(super) size: (u32, u32),
    /// How much speaks for a lost header of an earlier frame, on which those of the later ones build up.
    pub(super) doubt: u8,
}

/// The first macroblocks whose data is lost. Modes and coefficients lie apart, so one may be whole where the other is not, but coefficients
/// cannot be read without the modes.
#[derive(Clone, Copy)]
struct Loss {
    modes: usize,
    tokens: usize,
}

/// What a decoder finds in a frame.
struct Walk {
    /// That the macroblocks belong to a picture.
    modes: Vec<f32>,
    tokens: Vec<f32>,
    /// Places of the macroblocks at the upper and left edge that are predicted from those around them, of which some are missing.
    grey: Vec<usize>,
    modes_fit: bool,
    /// Nothing but zeros follows the last mode, as most encoders leave it. No fault gives that by chance.
    modes_end: bool,
    /// All of it was read and much more data follows, as when something was lost between two frames.
    has_surplus: bool,
    /// The same as `modes_end` for the partitions of the coefficients.
    tokens_end: Vec<bool>,
    data: Vec<u8>,
}

impl State {
    /// Takes into account that a frame was read to its end without a fault.
    pub(super) const fn note_whole_frame(&mut self) {
        if self.doubt < NO_SEARCH {
            self.doubt = 0;
        }
    }

    /// The other frame. `None` when nothing better than the frame itself is known.
    pub(super) fn stand_in(&mut self, data: &[u8], searches: &Searches) -> Option<StandIn> {
        // instead of numbers of slices the first macroblock that is lost
        let replaced = |data, from| StandIn {
            data,
            empty: vec![from],
            has_fault: true,
            unknown: 0.0,
        };
        let Ok((tag, rest)) = FrameTag::parse(data) else {
            self.doubt = NO_SEARCH;
            return Some(replaced(self.repetition(0)?, 0));
        };
        let count = self.place(&tag).count();
        if tag.is_key {
            self.doubt = 0;
        }
        let corrected = if self.doubt >= NO_SEARCH {
            None
        } else {
            searches.corrected(data, |decisions| {
                self.corrected(tag, rest, |data| self.faults(tag, data), decisions)
            })
        };
        let rest = corrected.as_deref().unwrap_or(rest);
        let walk = self.walk(tag, rest, None)?;
        let Loss { modes, tokens } = walk.loss(count);
        if tokens == count {
            let data = [&tag.to_bytes(tag.first_partition)?, rest].concat();
            return corrected.is_some().then_some(StandIn {
                empty: Vec::new(),
                ..replaced(data, 0)
            });
        }
        if modes < TOGETHER {
            self.doubt = NO_SEARCH;
        } else if tokens < count / EARLY {
            self.doubt = self.doubt.saturating_add(1);
        }
        if modes == 0 && !tag.is_key {
            return Some(replaced(self.repetition(tag.version)?, 0));
        }
        // without its coefficients such a macroblock is grey, and spreads over those behind it
        let smears = walk.grey.into_iter().find(|&index| !tag.is_key && index >= tokens);
        let loss = Loss {
            modes: smears.map_or(modes, |index| modes.min(index)),
            tokens,
        };
        Some(replaced(self.walk(tag, rest, Some(loss))?.data, tokens))
    }

    pub(super) fn place(&self, tag: &FrameTag) -> Place {
        Place::first(tag.size.unwrap_or(self.size))
    }

    /// The parts of a frame that can have the first fault and the macroblocks where they seem to have it. Nothing can be told of those behind
    /// it, as coefficients depend on the modes and on the coefficients of other partitions above them.
    fn faults(&self, tag: FrameTag, rest: &[u8]) -> Vec<Fault> {
        let place = self.place(&tag);
        let Some(walk) = self.walk(tag, rest, None) else {
            return vec![Fault {
                index: 0,
                part: Part::Modes,
            }];
        };
        if walk.loss(place.count()).tokens == place.count() {
            return Vec::new();
        }
        let partitions = walk.tokens_end.len();
        let of_partition = |partition: usize| {
            let rows = walk.tokens.chunks(place.columns).skip(partition).step_by(partitions);
            let (from, _) = intact_parts(rows.flatten().copied());
            let row = from / place.columns * partitions + partition;
            Fault {
                index: row * place.columns + from % place.columns,
                part: Part::Tokens(partition),
            }
        };
        let mut faults: Vec<_> = (0..partitions)
            .filter(|&partition| !walk.tokens_end[partition])
            .map(of_partition)
            .collect();
        if !walk.modes_end {
            let (modes, _) = intact_parts(with_coefficients(&walk.modes, &walk.tokens));
            faults.push(Fault {
                index: modes.saturating_sub(TOGETHER),
                part: Part::Modes,
            });
        }
        faults.sort_by_key(|fault| fault.index);
        let Some(first) = faults.first().copied() else {
            return faults;
        };
        let end = first.index + ROWS_OF_DOUBT * place.columns;
        let is_first = |fault: &Fault| fault.index <= end && (first.part != Part::Modes || fault.part == Part::Modes);
        faults.retain(is_first);
        faults
    }

    /// Goes through a frame. With a `loss` the result has the data of the other frame, without one it ends where the data does.
    fn walk(&self, tag: FrameTag, rest: &[u8], loss: Option<Loss>) -> Option<Walk> {
        let mut context = self.context.clone();
        let (first, tokens) = rest.split_at_checked(tag.first_partition).unwrap_or((rest, &[]));
        let mut bits = Copier::new(first, TOLERATED_BYTES, HABIT_STRENGTH);
        let header = context.read_header(&mut bits, tag.is_key);
        let skip_probability = header.skip_probability?;
        bits.take_evidence();
        let mut partitions: Vec<_> = split_partitions(tokens, header.partitions)
            .0
            .into_iter()
            .map(|data| Copier::new(data, TOLERATED_BYTES, HABIT_STRENGTH))
            .collect();
        let place = self.place(&tag);
        let mut segments = if tag.is_key { Vec::new() } else { self.segments.clone() };
        segments.resize(place.count(), 0);

        let outside = Macroblock::default();
        let mut above_row = vec![outside; place.columns];
        let mut above_contexts = vec![EdgeContext::default(); place.columns];
        let mut residual = Residual::EMPTY;
        let (mut modes, mut all_tokens) = (Vec::new(), Vec::new());
        let mut grey = Vec::new();
        let (mut has_modes, mut has_tokens) = (true, true);
        'rows: for row in 0..place.rows {
            if interrupt::requested() {
                return None;
            }
            let count = partitions.len();
            let tokens = partitions.get_mut(row % count)?;
            let mut left_context = EdgeContext::default();
            let (mut left, mut above_left) = (outside, outside);
            for (column, above_slot) in above_row.iter_mut().enumerate() {
                let index = row * place.columns + column;
                let above = *above_slot;
                let neighbours = Neighbours {
                    above: &above,
                    left: &left,
                    above_left: &above_left,
                };
                let place = Place { column, row, ..place };
                let has_lost_tokens = loss.is_some_and(|loss| index >= loss.tokens);
                let segment = segments.get_mut(index)?;
                let block = if loss.is_some_and(|loss| index >= loss.modes) {
                    write_plain(bits.written(), &context, &header, tag.is_key, &neighbours, *segment)
                } else {
                    let mut block = Macroblock {
                        segment: read_segment(&mut bits, &context, *segment),
                        ..outside
                    };
                    block.skip = if has_lost_tokens {
                        bits.replace(skip_probability, true);
                        true
                    } else {
                        bits.bool(skip_probability)
                    };
                    block.read_prediction(&mut bits, &context, &header, tag.is_key, &neighbours, place);
                    block
                };
                *segment = block.segment;
                if has_tokens && !block.skip {
                    residual.read_portable(
                        tokens,
                        &context.entropy.tokens,
                        &header.quantizers[usize::from(block.segment)],
                        block.has_second_luma_transform(),
                        &mut above_contexts[column],
                        &mut left_context,
                    );
                } else {
                    let has_second_luma = block.has_second_luma_transform();
                    above_contexts[column].clear(has_second_luma);
                    left_context.clear(has_second_luma);
                }
                if loss.is_none() {
                    has_modes = has_modes && bits.is_within_data();
                    has_tokens = has_tokens && has_modes && tokens.is_within_data();
                    if !has_modes {
                        break 'rows;
                    }
                    modes.push(bits.take_evidence());
                    if block.reference == Reference::Intra && (row == 0 || column == 0) {
                        grey.push(index);
                    }
                    if has_tokens {
                        all_tokens.push(tokens.take_evidence());
                    }
                }
                above_left = above;
                left = block;
                *above_slot = block;
            }
        }
        let used: usize = partitions
            .iter()
            .map(|partition| partition.bits().consumed_bytes())
            .sum();
        Some(Walk {
            tokens_end: partitions
                .iter()
                .map(|partition| has_tokens && partition.bits().is_at_end())
                .collect(),
            has_surplus: has_tokens && used < tokens.len() / 2,
            modes,
            tokens: all_tokens,
            grey,
            modes_end: has_modes && bits.bits().is_at_end(),
            modes_fit: has_modes && is_plausible_end(bits.bits()),
            data: assembled(
                tag,
                &bits.finish(),
                &partitions.into_iter().map(Copier::finish).collect::<Vec<_>>(),
            )?,
        })
    }

    /// A frame that shows the one before it again and changes nothing else.
    fn repetition(&self, version: u8) -> Option<Vec<u8>> {
        let tag = FrameTag {
            is_key: false,
            version,
            is_shown: true,
            first_partition: 0,
            size: None,
        };
        let mut bits = BoolEncoder::new();
        let header = self.context.write_header_without_changes(&mut bits);
        let place = self.place(&tag);
        let mut above_row = vec![Macroblock::default(); place.columns];
        for _row in 0..place.rows {
            let (mut left, mut above_left) = (Macroblock::default(), Macroblock::default());
            for above_slot in &mut above_row {
                let above = *above_slot;
                let neighbours = Neighbours {
                    above: &above,
                    left: &left,
                    above_left: &above_left,
                };
                left = write_plain(&mut bits, &self.context, &header, false, &neighbours, 0);
                above_left = above;
                *above_slot = left;
            }
        }
        assembled(tag, &bits.finish(), &[BoolEncoder::new().finish()])
    }
}

impl Walk {
    /// What is lost of a frame with `count` macroblocks.
    fn loss(&self, count: usize) -> Loss {
        let (modes, doubt_of_modes) = if self.modes_fit {
            (count, 0.0)
        } else {
            intact_parts(with_coefficients(&self.modes, &self.tokens))
        };
        let (tokens, doubt) = intact_parts(self.tokens.iter().take(modes).copied());
        if self.has_surplus && doubt + doubt_of_modes < LEAST_DOUBT {
            return Loss {
                modes: count,
                tokens: count,
            };
        }
        Loss { modes, tokens }
    }
}

/// The evidence of the modes together with that of all coefficients that can have been read with them.
fn with_coefficients(modes: &[f32], tokens: &[f32]) -> impl Iterator<Item = f32> {
    let (mut sum, mut best) = (0.0, 0.0);
    let gains = tokens
        .iter()
        .copied()
        .chain(std::iter::repeat(0.0))
        .map(move |evidence| {
            sum += evidence;
            let gain = f32::max(sum - best, 0.0);
            best += gain;
            gain
        });
    modes.iter().zip(gains).map(|(modes, gain)| modes + gain)
}

/// A macroblock without any data of its own.
fn write_plain(
    bits: &mut BoolEncoder,
    context: &Context,
    header: &FrameHeader,
    is_key: bool,
    neighbours: &Neighbours<'_>,
    segment: u8,
) -> Macroblock {
    write_segment(bits, context, segment);
    if let Some(probability) = header.skip_probability {
        bits.put(true, probability);
    }
    Macroblock {
        segment,
        ..Macroblock::write_plain(bits, context, header, is_key, neighbours)
    }
}

/// Puts the parts of a frame together. `None` when one is too large.
fn assembled(tag: FrameTag, first: &[u8], tokens: &[Vec<u8>]) -> Option<Vec<u8>> {
    let mut data = tag.to_bytes(first.len())?;
    data.extend(first);
    for partition in tokens.split_last()?.1 {
        let size = u32::try_from(partition.len()).ok()?.to_le_bytes();
        let (size, rest) = size.split_at(PARTITION_SIZE_BYTES);
        if rest != [0] {
            return None;
        }
        data.extend(size);
    }
    data.extend(tokens.iter().flatten());
    Some(data)
}

#[cfg(all(test, feature = "containers"))]
mod tests {
    use crate::{
        Limits,
        decoders::{common::damaging::assert_stand_ins_have_no_faults, vp8::Vp8Decoder},
    };

    #[test]
    fn stand_ins_have_no_faults() {
        let names = [
            "vp8/good.webm",
            "vp8/partitions.mkv",
            "vp8/alt_ref.webm",
            "vp8/odd_size.webm",
            "vp8/realtime.ivf",
        ];
        assert_stand_ins_have_no_faults(&names, || Vp8Decoder::new(Limits::default()));
    }
}
