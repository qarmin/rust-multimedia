//! Slices that take the place of damaged ones: what can be read of them is kept, and behind it all coding units are skipped, so
//! that they repeat the pictures around them.

mod skipped;

use std::{ops::Range, sync::Arc};

use self::skipped::Skipped;
use crate::decoders::{
    common::{
        StandIn,
        arithmetic_writer::DOUBTFUL_BITS,
        bit_reader::BitReader,
        bit_writer::{BitWriter, escape},
    },
    hevc::{
        picture_decoder::Trace,
        picture_set::PictureSet,
        sequence::Sequence,
        slice_header::{Segment, SliceHeader, SliceKind, index_bits},
        unit::HEADER_BYTES,
    },
};

/// A slice as it came, with the sets it needs.
pub struct DamagedSlice<'a> {
    pub unit: &'a [u8],
    pub payload: Vec<u8>,
    pub segment: Segment,
    pub sequence: Arc<Sequence>,
    pub set: Arc<PictureSet>,
    /// `None` when its blocks were never looked at.
    pub trace: Option<&'a Trace>,
}

impl DamagedSlice<'_> {
    /// `None` for slices that cannot be replaced.
    fn header(&self) -> Option<&SliceHeader> {
        let header = self.segment.header.as_ref()?;
        let is_simple = self.set.tiles.is_none() && !header.refers_to_itself;
        is_simple.then_some(header)
    }

    /// The unit with the same header for blocks from `address` on, whose rows end behind these lengths.
    fn with_blocks(&self, address: usize, lengths: &[u32], blocks: &[u8]) -> Vec<u8> {
        let mut writer = BitWriter::default();
        writer.u(1, (address == 0).into()).ue(self.segment.start.picture_set);
        if address > 0 {
            if self.set.has_dependent_segments {
                writer.u(1, 0);
            }
            let count = self.sequence.columns() * self.sequence.rows();
            writer.u(index_bits(count as usize), address as u32);
        }
        let mut reader = BitReader::new(&self.payload);
        reader.skip(self.segment.fields.start as u32);
        for _ in self.segment.fields.clone() {
            writer.u(1, reader.read(1));
        }
        if self.set.has_wavefronts {
            writer.ue(lengths.len() as u32);
            if let Some(longest) = lengths.iter().max() {
                let bits = longest.wrapping_sub(1).bit_width().max(1);
                writer.ue(bits - 1);
                for length in lengths {
                    writer.u(bits, length.wrapping_sub(1));
                }
            }
        }
        if self.set.has_header_extension {
            writer.ue(0);
        }
        let mut payload = writer.finish();
        payload.extend_from_slice(blocks);
        let mut unit = self.unit.get(..HEADER_BYTES).unwrap_or_default().to_vec();
        escape(&payload, &mut unit);
        unit
    }

    fn empty(&self, blocks: Range<usize>) -> Option<Vec<u8>> {
        let header = self.header().filter(|header| header.kind != SliceKind::Intra)?;
        let parts = Skipped::new(&self.sequence, &self.set, header, blocks.start).parts(blocks.clone());
        let (_, others) = parts.split_last()?;
        let lengths: Vec<_> = others.iter().map(|part| escaped_length(part)).collect();
        Some(self.with_blocks(blocks.start, &lengths, &parts.concat()))
    }

    /// The slice up to a block that is far enough from the fault, and the number of the next one.
    fn readable(&self, trace: &Trace) -> Option<(Vec<u8>, usize)> {
        self.header()?;
        let end = trace.cuts.last()?.1.position.checked_sub(DOUBTFUL_BITS)?;
        let mut sound = trace.cuts.iter().rev().filter(|(_, cut)| cut.position <= end);
        sound.find_map(|&(next, cut)| {
            let columns = self.sequence.columns() as usize;
            let next = next as usize;
            let rows = if self.set.has_wavefronts {
                (next - 1) / columns - self.segment.address / columns
            } else {
                0
            };
            let lengths = self.segment.part_lengths.get(..rows)?;
            let payload = cut.ended(&self.payload)?;
            let blocks = payload.get(self.segment.data..)?;
            Some((self.with_blocks(self.segment.address, lengths, blocks), next))
        })
    }
}

/// With the bytes that keep start codes out. A part never ends with a zero, so that it can be counted alone.
fn escaped_length(part: &[u8]) -> u32 {
    let mut escaped = Vec::new();
    escape(part, &mut escaped);
    escaped.len() as u32
}

/// Units for the picture of these slices, `None` when a part of it cannot be replaced.
pub fn stand_in(slices: &[DamagedSlice<'_>]) -> Option<(Vec<Vec<u8>>, StandIn)> {
    if slices.iter().any(|slice| slice.segment.header.is_none()) {
        return None;
    }
    // damage without any fault may be anywhere
    replaced(slices, true).or_else(|| replaced(slices, false))
}

fn replaced(slices: &[DamagedSlice<'_>], keeps_readable: bool) -> Option<(Vec<Vec<u8>>, StandIn)> {
    let mut units = Vec::new();
    let mut empty = Vec::new();
    let mut covered = 0;
    let mut fill = |units: &mut Vec<Vec<u8>>, slice: &DamagedSlice<'_>, missing: Range<usize>| {
        if !missing.is_empty() {
            empty.push(units.len());
            units.push(slice.empty(missing)?);
        }
        Some(())
    };
    for slice in slices.iter().filter(|_| keeps_readable) {
        let first = slice.segment.address;
        if first < covered {
            return None;
        }
        let Some(trace) = slice.trace else { continue };
        let kept = if trace.is_whole {
            trace.cuts.last().map(|&(next, _)| (slice.unit.to_vec(), next as usize))
        } else {
            slice.readable(trace)
        };
        if let Some((unit, next)) = kept {
            fill(&mut units, slice, covered..first)?;
            units.push(unit);
            covered = next;
        }
    }
    let last = slices.last()?;
    let count = (last.sequence.columns() * last.sequence.rows()) as usize;
    fill(&mut units, last, covered..count)?;
    let has_fault = keeps_readable;
    (!empty.is_empty()).then_some((
        units,
        StandIn {
            data: Vec::new(),
            empty,
            has_fault,
        },
    ))
}
