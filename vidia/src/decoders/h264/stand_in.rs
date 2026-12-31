//! Slices that take the place of damaged ones: what can be read of them is kept, and behind it all macroblocks are skipped,
//! so that they repeat the pictures around them.

use std::ops::Range;

use crate::decoders::{
    common::{
        StandIn,
        arithmetic_writer::ArithmeticWriter,
        bit_reader::BitReader,
        bit_writer::{BitWriter, escape},
    },
    h264::{
        bits::{Fields, unescape},
        decoding::{Rules, trace},
        entropy::{Cut, engine::Context},
        parameters::ParameterSets,
        slice_header::{SliceHeader, SliceKind},
        units::{UnitType, unit_type},
    },
};

/// Of `mb_skip_flag` in P and in B slices, clause 9.3.3.1.1.1. Next to skipped macroblocks it is always the first of three.
const SKIP_P: usize = 11;
const SKIP_B: usize = 24;
/// Damaged data makes sense for a while before something is impossible, so that much in front of the fault is not trusted.
const DOUBTFUL_BITS: usize = 2048;

struct Slice {
    unit_header: u8,
    header: SliceHeader,
    /// Without the escapes.
    payload: Vec<u8>,
    /// Bits of the header behind the number of the first macroblock.
    fields: Range<usize>,
}

impl Slice {
    /// `None` when the header cannot be read or the slice is of a kind that cannot be replaced.
    fn new(sets: &mut ParameterSets, unit: &[u8]) -> Option<Self> {
        let (&unit_header, payload) = unit.split_first()?;
        let payload = unescape(payload).into_owned();
        let mut fields = Fields::new(&payload);
        let header = SliceHeader::parse(&mut fields, unit_header, |id| sets.picture_set(id)).ok()?;
        let end = fields.bits.position();
        let mut fields = Fields::new(&payload);
        let _first_macroblock = fields.unsigned().ok()?;
        let start = fields.bits.position();
        let is_simple =
            !header.sequence().format.separate_planes && header.set.groups.is_none() && header.redundant == 0;
        is_simple.then_some(Self {
            unit_header,
            header,
            payload,
            fields: start..end,
        })
    }

    /// Macroblocks of the picture, or pairs of them where they come in pairs.
    fn count(&self) -> u32 {
        let sequence = self.header.sequence();
        let is_half = self.header.field.is_some() || self.header.is_adaptive();
        sequence.width * sequence.height / if is_half { 2 } else { 1 }
    }

    fn unit(&self, payload: &[u8]) -> Vec<u8> {
        let mut unit = vec![self.unit_header];
        escape(payload, &mut unit);
        unit
    }

    /// A slice with the same header in which all these macroblocks are skipped.
    fn empty(&self, macroblocks: Range<u32>) -> Option<Vec<u8>> {
        let header = &self.header;
        let context = match header.kind {
            SliceKind::P => SKIP_P,
            SliceKind::B => SKIP_B,
            _ => return None,
        };
        let mut writer = BitWriter::default();
        writer.ue(macroblocks.start);
        let mut reader = BitReader::new(&self.payload);
        reader.skip(self.fields.start as u32);
        for _ in self.fields.clone() {
            writer.u(1, reader.read(1));
        }
        let count = macroblocks.end.saturating_sub(macroblocks.start);
        let paired = if header.is_adaptive() { 2 } else { 1 };
        if !header.set.uses_cabac {
            return Some(self.unit(&writer.ue(count * paired).finish()));
        }
        writer.align(true);
        let mut context = Context::new(context, header.cabac_table as usize, header.quantiser);
        let mut arithmetic = ArithmeticWriter::new(&mut writer);
        for left in (0..count).rev() {
            for _ in 0..paired {
                let (ranges, is_least) = context.code(true);
                arithmetic.decide(ranges, is_least);
            }
            arithmetic.terminate(left == 0);
        }
        Some(self.unit(&writer.take()))
    }

    /// The slice up to a macroblock that is far enough from the fault, and the number of the next one.
    fn readable(&self, cuts: &[(u32, Option<Cut>)]) -> Option<(Vec<u8>, u32)> {
        let mut cuts = cuts.iter().rev().filter_map(|&(next, cut)| Some((next, cut?)));
        let (_, last) = cuts.next()?;
        let end = last.position.checked_sub(DOUBTFUL_BITS)?;
        let sound = cuts.filter(|(_, cut)| cut.position <= end);
        let mut ended = sound.filter_map(|(next, cut)| Some((self.unit(&cut.ended(&self.payload)?), next)));
        ended.next()
    }
}

/// Units for the picture or the two fields that these units hold, `None` when a part of them cannot be replaced.
pub(super) fn stand_in<'a>(
    sets: &mut ParameterSets,
    units: impl Iterator<Item = &'a [u8]>,
    rules: Rules,
) -> Option<(Vec<Vec<u8>>, StandIn)> {
    let mut slices = Vec::new();
    for unit in units {
        match unit.first().map(|&header| unit_type(header)) {
            // of several slices those that can be read tell enough
            Some(UnitType::Slice) => slices.extend(Slice::new(sets, unit)),
            Some(UnitType::IdrSlice | UnitType::SliceHeaders) => return None,
            _ => {}
        }
    }
    let pictures = slices.chunk_by(|before, slice| !slice.header.starts_picture(&before.header));
    let pictures: Vec<_> = pictures.collect();
    let replaced = |keeps_all: bool| {
        let mut units = Vec::new();
        let mut empty = Vec::new();
        for picture in &pictures {
            replace(picture, rules, keeps_all, &mut units, &mut empty)?;
        }
        (!empty.is_empty()).then_some((
            units,
            StandIn {
                data: Vec::new(),
                empty,
            },
        ))
    };
    // damage without any fault may be anywhere
    replaced(true).or_else(|| replaced(false))
}

fn replace(
    picture: &[Slice],
    rules: Rules,
    keeps_readable: bool,
    units: &mut Vec<Vec<u8>>,
    empty: &mut Vec<usize>,
) -> Option<()> {
    let mut covered = 0;
    let mut fill = |units: &mut Vec<Vec<u8>>, slice: &Slice, missing: Range<u32>| {
        if !missing.is_empty() {
            empty.push(units.len());
            units.push(slice.empty(missing)?);
        }
        Some(())
    };
    for slice in picture.iter().filter(|_| keeps_readable) {
        let first = slice.header.first_macroblock;
        if first < covered {
            return None;
        }
        let (cuts, is_whole) = trace(&slice.header, &slice.payload, slice.fields.end, rules);
        let kept = if is_whole {
            cuts.last().map(|&(next, _)| (slice.unit(&slice.payload), next))
        } else {
            slice.readable(&cuts)
        };
        if let Some((unit, next)) = kept {
            fill(units, slice, covered..first)?;
            units.push(unit);
            covered = next;
        }
    }
    let last = picture.last()?;
    fill(units, last, covered..last.count())
}
