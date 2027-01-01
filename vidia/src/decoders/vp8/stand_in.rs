//! Frames that take the place of damaged ones: the part that can be read as it is, and behind it what the picture before shows.
//!
//! No decoder notices where a frame goes wrong, and each shows noise from there on, which stays in all frames up to the next key frame.

use super::{
    PARTITION_SIZE_BYTES,
    bits::{TOLERATED_BYTES, is_plausible_end},
    header::{Context, FrameHeader, FrameTag},
    modes::{Macroblock, Neighbours, Place, Reference, read_segment, write_segment},
    residual::{EdgeContext, Residual},
    split_partitions,
};
use crate::decoders::common::{
    StandIn,
    bool_decoder::Decisions,
    bool_encoder::BoolEncoder,
    desync::{Copier, intact_parts},
    interrupt,
};

/// Measured on frames with single wrong bits, whose probabilities are often those of the frames before.
const HABIT_STRENGTH: f32 = 1.4;
/// Evidence with which a frame counts as damaged that may only be followed by other data.
const LEAST_DOUBT: f32 = 8.0;

/// What a frame needs to know of those before it, without their pictures.
#[derive(Clone, Default)]
pub(super) struct State {
    pub(super) context: Context,
    pub(super) segments: Vec<u8>,
    pub(super) size: (u32, u32),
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
    /// All of it was read and much more data follows, as when something was lost between two frames.
    has_surplus: bool,
    data: Vec<u8>,
}

impl State {
    /// The other frame. `None` when nothing better than the frame itself is known.
    pub(super) fn stand_in(&self, data: &[u8]) -> Option<StandIn> {
        // instead of numbers of slices the first macroblock that is lost
        let replaced = |data, from| StandIn {
            data,
            empty: vec![from],
            has_fault: true,
            unknown: 0.0,
        };
        let Ok((tag, rest)) = FrameTag::parse(data) else {
            return Some(replaced(self.repetition(0)?, 0));
        };
        let count = self.place(&tag).count();
        let walk = self.walk(tag, rest, None)?;
        let (modes, doubt_of_modes) = if walk.modes_fit {
            (count, 0.0)
        } else {
            intact_parts(with_coefficients(&walk.modes, &walk.tokens))
        };
        let (tokens, doubt) = intact_parts(walk.tokens.iter().take(modes).copied());
        if tokens == count || walk.has_surplus && doubt + doubt_of_modes < LEAST_DOUBT {
            return None;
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

    fn place(&self, tag: &FrameTag) -> Place {
        Place::first(tag.size.unwrap_or(self.size))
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
            has_surplus: has_tokens && used < tokens.len() / 2,
            modes,
            tokens: all_tokens,
            grey,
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
