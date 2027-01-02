//! Slices that take the place of damaged ones: what can be read of them is kept, and behind it all coding units are skipped, so
//! that they repeat the pictures around them. Slices without prediction from other pictures go on with something plain.

mod plain;
mod references;
mod skipped;

use std::{ops::Range, sync::Arc};

pub use self::references::{Demand, Moment, demand};
use self::{
    plain::{Plain, Readable},
    skipped::Skipped,
};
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
        reference_set::ReferenceSet,
        sequence::Sequence,
        slice_header::{Segment, SliceHeader, SliceKind, index_bits},
        unit::{HEADER_BYTES, UnitHeader},
    },
};

/// A slice as it came, with the sets it needs.
pub struct DamagedSlice<'a> {
    pub unit: &'a [u8],
    pub header: UnitHeader,
    pub payload: Vec<u8>,
    pub segment: Segment,
    pub sequence: Arc<Sequence>,
    pub set: Arc<PictureSet>,
    /// `None` when its blocks were never looked at.
    pub trace: Option<&'a Trace>,
}

impl DamagedSlice<'_> {
    /// `None` for slices that cannot be replaced.
    fn simple_header(&self) -> Option<&SliceHeader> {
        let header = self.segment.header.as_ref()?;
        let is_simple = self.set.tiles.is_none() && !header.refers_to_itself;
        is_simple.then_some(header)
    }

    /// The unit with the same header, but maybe other references, for blocks from `address` on, whose rows end behind these lengths.
    fn with_blocks(
        &self,
        address: usize,
        lengths: &[u32],
        blocks: &[u8],
        references: Option<&ReferenceSet>,
    ) -> Vec<u8> {
        let mut writer = BitWriter::default();
        writer.u(1, (address == 0).into());
        if self.header.is_random_access() {
            writer.u(1, self.segment.start.discards_earlier.into());
        }
        writer.ue(self.segment.start.picture_set);
        if address > 0 {
            if self.set.has_dependent_segments {
                writer.u(1, 0);
            }
            let count = self.sequence.columns() * self.sequence.rows();
            writer.u(index_bits(count as usize), address as u32);
        }
        let copy = |writer: &mut BitWriter, fields: Range<usize>| {
            let mut reader = BitReader::new(&self.payload);
            reader.skip(fields.start as u32);
            for _ in fields {
                writer.u(1, reader.read(1));
            }
        };
        let fields = self.segment.fields.clone();
        match (references, &self.segment.header) {
            (Some(references), Some(header)) if !header.reference_fields.is_empty() => {
                copy(&mut writer, fields.start..header.reference_fields.start);
                // not one of the sequence
                writer.u(1, 0);
                references.write(&mut writer, !self.sequence.reference_sets.is_empty());
                copy(&mut writer, header.reference_fields.end..fields.end);
            }
            _ => copy(&mut writer, fields),
        }
        if self.set.has_wavefronts || self.set.tiles.is_some() {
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

    pub fn with_references(&self, references: &ReferenceSet) -> Vec<u8> {
        if self.segment.header.is_none() {
            return self.unit.to_vec();
        }
        let blocks = self.payload.get(self.segment.data..).unwrap_or_default();
        self.with_blocks(
            self.segment.address,
            &self.segment.part_lengths,
            blocks,
            Some(references),
        )
    }

    fn is_plain(&self) -> bool {
        let header = self.segment.header.as_ref();
        header.is_some_and(|header| header.kind == SliceKind::Intra)
    }

    /// A slice that begins inside of a row may not go on in the next one when rows are coded side by side.
    fn in_slices(&self, blocks: Range<usize>) -> impl Iterator<Item = Range<usize>> + use<> {
        let columns = self.sequence.columns() as usize;
        let is_cut = self.set.has_wavefronts && !blocks.start.is_multiple_of(columns);
        let middle = if is_cut {
            blocks.start.next_multiple_of(columns).min(blocks.end)
        } else {
            blocks.start
        };
        [blocks.start..middle, middle..blocks.end]
            .into_iter()
            .filter(|part| !part.is_empty())
    }

    fn empty(&self, blocks: Range<usize>) -> Option<Vec<u8>> {
        let header = self.simple_header()?;
        let parts = if self.is_plain() {
            Plain::new(&self.sequence, &self.set, header, blocks.start)?.parts(None, blocks.clone())?
        } else {
            Skipped::new(&self.sequence, &self.set, header, blocks.start).parts(blocks.clone())
        };
        let (_, others) = parts.split_last()?;
        let lengths: Vec<_> = others.iter().map(|part| escaped_length(part)).collect();
        Some(self.with_blocks(blocks.start, &lengths, &parts.concat(), None))
    }

    /// The slice without prediction from other pictures up to a block that is far enough from the fault, continued up to the block
    /// `end`, and the number of the first one that is not its own.
    fn continued(&self, trace: &Trace, end: usize) -> Option<(Vec<u8>, usize)> {
        let header = self.simple_header()?;
        let last = trace.cuts.last()?.1.position.checked_sub(DOUBTFUL_BITS)?;
        let count = trace.cuts.iter().take_while(|(_, cut)| cut.position <= last).count();
        let (next, cut) = trace.cuts.get(..count)?.last()?;
        let next = *next as usize;
        if next >= end {
            return None;
        }
        let readable = Readable {
            payload: &self.payload,
            cut,
            states: trace.states.get(..count)?,
        };
        let plain = Plain::new(&self.sequence, &self.set, header, self.segment.address)?;
        let mut parts = plain.parts(Some(&readable), next..end)?;
        // which has everything in front of it
        let first = parts.first_mut()?;
        *first = first.get(self.segment.data..)?.to_vec();
        let columns = self.sequence.columns() as usize;
        let rows = if self.set.has_wavefronts {
            (next - 1) / columns - self.segment.address / columns
        } else {
            0
        };
        let mut lengths = self.segment.part_lengths.get(..rows)?.to_vec();
        let whole: u32 = lengths.iter().sum();
        let (_, others) = parts.split_last()?;
        lengths.extend(others.iter().map(|part| escaped_length(part)));
        if let Some(length) = lengths.get_mut(rows) {
            *length = length.checked_sub(whole)?;
        }
        let blocks = parts.concat();
        Some((self.with_blocks(self.segment.address, &lengths, &blocks, None), next))
    }

    /// The slice up to a block that is far enough from the fault, and the number of the next one.
    fn readable(&self, trace: &Trace) -> Option<(Vec<u8>, usize)> {
        self.simple_header()?;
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
            Some((self.with_blocks(self.segment.address, lengths, blocks, None), next))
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
    let last = slices.last()?;
    let count = (last.sequence.columns() * last.sequence.rows()) as usize;
    let mut units = Vec::new();
    let mut empty = Vec::new();
    let mut covered = 0;
    let mut unknown = 0;
    let mut fill = |units: &mut Vec<Vec<u8>>, slice: &DamagedSlice<'_>, missing: Range<usize>| {
        if slice.is_plain() {
            unknown += missing.len();
        }
        for part in slice.in_slices(missing) {
            empty.push(units.len());
            units.push(slice.empty(part)?);
        }
        Some(())
    };
    let mut continued = 0;
    for (index, slice) in slices.iter().enumerate().filter(|_| keeps_readable) {
        let first = slice.segment.address;
        if first < covered {
            return None;
        }
        let Some(trace) = slice.trace else { continue };
        let kept = if trace.is_whole {
            trace.cuts.last().map(|&(next, _)| (slice.unit.to_vec(), next as usize))
        } else if slice.is_plain() {
            let end = slices.get(index + 1).map_or(count, |next| next.segment.address);
            slice.continued(trace, end).map(|(unit, next)| {
                continued += end - next;
                (unit, end)
            })
        } else {
            slice.readable(trace)
        };
        if let Some((unit, next)) = kept {
            fill(&mut units, slice, covered..first)?;
            units.push(unit);
            covered = next;
        }
    }
    fill(&mut units, last, covered..count)?;
    let has_fault = keeps_readable;
    unknown += continued;
    (!empty.is_empty() || continued > 0).then_some((
        units,
        StandIn {
            data: Vec::new(),
            empty,
            has_fault,
            unknown: unknown as f64 / count as f64,
        },
    ))
}
