//! Headers of slice segments, ITU-T H.265 clause 7.3.6.

use std::ops::Range;

use crate::decoders::hevc::{
    fault::{Fault, Outcome, ensure},
    picture_set::{Deblocking, PictureSet},
    reference_set::{ReferenceSet, parse_reference_set},
    screen_content::MotionResolution,
    sequence::Sequence,
    unit::{Fields, UnitHeader},
    weights::Weights,
};

const WHAT: &str = "HEVC slice header";
const MAX_ACTIVE: u32 = 15;
const MAX_LONG_TERM: u32 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SliceKind {
    Bidirectional,
    Forward,
    Intra,
}

/// What stands in front of all fields that need the parameter sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SliceStart {
    pub is_first: bool,
    pub discards_earlier: bool,
    pub picture_set: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LongTerm {
    /// Distance from the current picture when `has_whole_order`, else the lower bits of the picture order count.
    pub order: i32,
    pub has_whole_order: bool,
    pub is_used: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Collocated {
    pub list: usize,
    pub index: usize,
}

/// Fields of a slice, which its dependent segments share.
#[derive(Clone, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "independent flags of the format")]
pub struct SliceHeader {
    pub kind: SliceKind,
    pub is_shown: bool,
    pub order_lsb: u32,
    pub references: ReferenceSet,
    /// Bits that the set of references takes in the header, none for one of the sequence.
    pub reference_bits: usize,
    /// Of the header, those that tell the set of references.
    pub reference_fields: Range<usize>,
    pub long_term: Vec<LongTerm>,
    pub has_temporal_motion: bool,
    /// Sample adaptive offsets of luma and chroma.
    pub offsets: [bool; 2],
    /// Length of both lists of references.
    pub active: [usize; 2],
    pub list_entries: [Option<Vec<u8>>; 2],
    pub has_zero_second_difference: bool,
    pub uses_other_contexts: bool,
    pub collocated: Option<Collocated>,
    pub weights: Option<Weights>,
    pub merge_candidates: usize,
    /// Whether the picture is the last one of its own references.
    pub refers_to_itself: bool,
    pub has_whole_motion: bool,
    pub qp: i32,
    pub chroma_qp_offsets: [i32; 2],
    /// Of blocks with the color transform, for all planes.
    pub color_qp_offsets: [i32; 3],
    pub chooses_chroma_qp: bool,
    pub deblocking: Deblocking,
    pub filters_across: bool,
}

/// A slice segment: its place and, unless it continues the slice before it, the header of a slice.
#[derive(PartialEq, Eq)]
pub struct Segment {
    pub start: SliceStart,
    /// Raster address of its first coding tree block.
    pub address: usize,
    pub header: Option<SliceHeader>,
    /// Bits of the header of the slice.
    pub fields: Range<usize>,
    /// Where the coded blocks begin in the payload.
    pub data: usize,
    /// Bytes of their parts, rows of blocks or tiles, except for the last one.
    pub part_lengths: Vec<u32>,
}

impl SliceStart {
    pub fn parse(payload: &[u8], unit: UnitHeader) -> Outcome<Self> {
        Self::read(&mut Fields::new(payload), unit)
    }

    fn read(fields: &mut Fields<'_>, unit: UnitHeader) -> Outcome<Self> {
        let is_first = fields.flag();
        let discards_earlier = unit.is_random_access() && fields.flag();
        let picture_set = fields.up_to(63, WHAT)?;
        fields.finish()?;
        Ok(Self {
            is_first,
            discards_earlier,
            picture_set,
        })
    }
}

/// `Ceil( Log2( count ) )`
pub const fn index_bits(count: usize) -> u32 {
    if count > 1 { (count - 1).bit_width() } else { 0 }
}

impl Segment {
    pub fn parse(payload: &[u8], unit: UnitHeader, sequence: &Sequence, picture: &PictureSet) -> Outcome<Self> {
        let mut fields = Fields::new(payload);
        let fields = &mut fields;
        let start = SliceStart::read(fields, unit)?;
        let mut is_dependent = false;
        let mut address = 0;
        if !start.is_first {
            is_dependent = picture.has_dependent_segments && fields.flag();
            let count = (sequence.columns() * sequence.rows()) as usize;
            address = fields.bits(index_bits(count)) as usize;
            ensure(address > 0 && address < count, WHAT)?;
        }
        let first_bit = fields.position();
        let header = if is_dependent {
            None
        } else {
            Some(SliceHeader::parse(fields, unit, sequence, picture)?)
        };
        let header_bits = first_bit..fields.position();
        let mut part_lengths = Vec::new();
        if picture.tiles.is_some() || picture.has_wavefronts {
            let most = sequence.rows() * picture.tiles.as_ref().map_or(1, |tiles| tiles.columns);
            let count = fields.up_to(most, WHAT)?;
            if count > 0 {
                let bits = fields.up_to(31, WHAT)? + 1;
                part_lengths = (0..count).map(|_| fields.bits(bits).wrapping_add(1)).collect();
                fields.finish()?;
            }
        }
        if picture.has_header_extension {
            let bytes = fields.up_to(256, WHAT)?;
            fields.skip(bytes * 8);
        }
        let data = fields.align()?;
        Ok(Self {
            start,
            address,
            header,
            fields: header_bits,
            data,
            part_lengths,
        })
    }
}

impl SliceHeader {
    fn parse(fields: &mut Fields<'_>, unit: UnitHeader, sequence: &Sequence, picture: &PictureSet) -> Outcome<Self> {
        fields.skip(picture.extra_slice_bits);
        let kind = match fields.up_to(2, WHAT)? {
            0 => SliceKind::Bidirectional,
            1 => SliceKind::Forward,
            _ => SliceKind::Intra,
        };
        let refers_to_itself = picture.extension(sequence)?.screen.refers_to_itself;
        ensure(!refers_to_itself || sequence.screen.refers_to_itself, WHAT)?;
        let mut header = Self {
            kind,
            is_shown: !picture.has_output_flag || fields.flag(),
            order_lsb: 0,
            references: ReferenceSet::default(),
            reference_bits: 0,
            reference_fields: 0..0,
            long_term: Vec::new(),
            has_temporal_motion: false,
            offsets: [false; 2],
            active: [0; 2],
            list_entries: [None, None],
            has_zero_second_difference: false,
            uses_other_contexts: false,
            collocated: None,
            weights: None,
            merge_candidates: 0,
            refers_to_itself,
            has_whole_motion: false,
            qp: 0,
            chroma_qp_offsets: [0; 2],
            color_qp_offsets: [0; 3],
            chooses_chroma_qp: false,
            deblocking: picture.deblocking,
            filters_across: picture.filters_across_slices,
        };
        if !unit.is_idr() {
            header.parse_references(fields, sequence)?;
        }
        if sequence.has_sample_offsets {
            header.offsets = [fields.flag(), sequence.chroma_format != 0 && fields.flag()];
        }
        if kind != SliceKind::Intra {
            header.parse_prediction(fields, sequence, picture)?;
        }
        header.parse_filters(fields, sequence, picture)?;
        fields.finish()?;
        Ok(header)
    }

    fn parse_references(&mut self, fields: &mut Fields<'_>, sequence: &Sequence) -> Outcome<()> {
        self.order_lsb = fields.bits(sequence.log2_order_modulus);
        let first_bit = fields.position();
        self.references = if fields.flag() {
            let index = fields.bits(index_bits(sequence.reference_sets.len())) as usize;
            let set = sequence.reference_sets.get(index);
            set.ok_or(Fault::Invalid(WHAT))?.clone()
        } else {
            let start = fields.position();
            let set = parse_reference_set(fields, &sequence.reference_sets, true)?;
            self.reference_bits = fields.position() - start;
            set
        };
        self.reference_fields = first_bit..fields.position();
        if let Some(candidates) = &sequence.long_term_candidates {
            let listed = if candidates.is_empty() {
                0
            } else {
                fields.up_to(MAX_LONG_TERM, WHAT)?
            };
            let own = fields.up_to(MAX_LONG_TERM, WHAT)?;
            let mut cycles = 0;
            for index in 0..listed + own {
                let (lsb, is_used) = if index < listed {
                    let candidate = candidates.get(fields.bits(index_bits(candidates.len())) as usize);
                    let candidate = candidate.ok_or(Fault::Invalid(WHAT))?;
                    (candidate.order_lsb, candidate.is_used)
                } else {
                    (fields.bits(sequence.log2_order_modulus), fields.flag())
                };
                if index == listed {
                    cycles = 0;
                }
                let has_whole_order = fields.flag();
                if has_whole_order {
                    cycles = fields.unsigned()?.wrapping_add(cycles);
                }
                // the distance in cycles counts from the one of the current picture
                let back = cycles.wrapping_shl(sequence.log2_order_modulus);
                let order = if has_whole_order {
                    lsb.wrapping_sub(back).wrapping_sub(self.order_lsb)
                } else {
                    lsb
                };
                self.long_term.push(LongTerm {
                    order: order as i32,
                    has_whole_order,
                    is_used,
                });
            }
        }
        if sequence.has_temporal_motion {
            self.has_temporal_motion = fields.flag();
        }
        Ok(())
    }

    /// Pictures that slices of this picture may refer to, `NumPicTotalCurr`.
    pub fn used_references(&self) -> usize {
        let short = self.references.before.iter().chain(&self.references.after);
        let long = self.long_term.iter().filter(|entry| entry.is_used);
        short.filter(|entry| entry.is_used).count() + long.count() + usize::from(self.refers_to_itself)
    }

    /// Place of an entry of a list among the `count` pictures it is made of, clause 8.3.4.
    pub fn place(&self, list: usize, index: usize, count: usize) -> usize {
        match &self.list_entries[list] {
            Some(entries) => usize::from(entries[index]) % count,
            // the picture itself is always in the first list
            None if self.refers_to_itself && list == 0 && index + 1 == self.active[0] && count > index => count - 1,
            None => index % count,
        }
    }

    fn is_itself(&self, list: usize, index: usize) -> bool {
        let count = self.used_references();
        self.refers_to_itself && self.place(list, index, count) + 1 == count
    }

    fn parse_prediction(&mut self, fields: &mut Fields<'_>, sequence: &Sequence, picture: &PictureSet) -> Outcome<()> {
        let is_bidirectional = self.kind == SliceKind::Bidirectional;
        let lists = if is_bidirectional { 2 } else { 1 };
        let mut active = picture.default_active;
        if fields.flag() {
            for count in &mut active[..lists] {
                *count = fields.up_to(MAX_ACTIVE - 1, WHAT)? + 1;
            }
        }
        for (to, from) in self.active.iter_mut().zip(active).take(lists) {
            *to = from as usize;
        }
        let used = self.used_references();
        ensure(used > 0, "HEVC slice without references")?;
        if picture.modifies_lists && used > 1 {
            for list in 0..lists {
                if fields.flag() {
                    let entries = (0..self.active[list]).map(|_| fields.bits(index_bits(used)) as u8);
                    let entries: Vec<_> = entries.collect();
                    ensure(entries.iter().all(|&entry| usize::from(entry) < used), WHAT)?;
                    self.list_entries[list] = Some(entries);
                }
            }
        }
        self.has_zero_second_difference = is_bidirectional && fields.flag();
        self.uses_other_contexts = picture.has_context_choice && fields.flag();
        if self.has_temporal_motion {
            let list = usize::from(is_bidirectional && !fields.flag());
            let index = if self.active[list] > 1 {
                fields.up_to(self.active[list] as u32 - 1, WHAT)? as usize
            } else {
                0
            };
            ensure(
                !self.is_itself(list, index),
                "HEVC picture with its own motion as a reference",
            )?;
            self.collocated = Some(Collocated { list, index });
        }
        let is_weighted = if is_bidirectional {
            picture.weights_both
        } else {
            picture.weights_forward
        };
        if is_weighted {
            let has_weights = |list| {
                (0..self.active[list])
                    .map(|index| !self.is_itself(list, index))
                    .collect()
            };
            let has_weights: Vec<Vec<bool>> = (0..lists).map(has_weights).collect();
            self.weights = Some(Weights::parse(fields, sequence, &has_weights)?);
        }
        self.merge_candidates = 5 - fields.up_to(4, WHAT)? as usize;
        self.has_whole_motion = match sequence.screen.motion_resolution {
            MotionResolution::Quarters => false,
            MotionResolution::Whole => true,
            MotionResolution::BySlice => fields.flag(),
        };
        Ok(())
    }

    fn parse_filters(&mut self, fields: &mut Fields<'_>, sequence: &Sequence, picture: &PictureSet) -> Outcome<()> {
        const MAX_CHROMA_QP_OFFSET: i32 = 12;
        self.qp = picture.initial_qp + fields.between(-(51 + 48), 51 + 48, WHAT)?;
        let lowest = -6 * (sequence.depths[0] as i32 - 8);
        ensure((lowest..=51).contains(&self.qp), WHAT)?;
        self.chroma_qp_offsets = picture.chroma_qp_offsets;
        if picture.has_slice_chroma_offsets {
            for offset in &mut self.chroma_qp_offsets {
                *offset += fields.between(-MAX_CHROMA_QP_OFFSET, MAX_CHROMA_QP_OFFSET, WHAT)?;
                ensure(offset.abs() <= MAX_CHROMA_QP_OFFSET, WHAT)?;
            }
        }
        let extension = picture.extension(sequence)?;
        if let Some(transform) = &extension.screen.color_transform {
            self.color_qp_offsets = transform.slice_offsets(fields, WHAT)?;
        }
        self.chooses_chroma_qp = extension.chroma_qp_choice.is_some() && fields.flag();
        if picture.overrides_deblocking && fields.flag() {
            self.deblocking = Deblocking::parse(fields)?;
        }
        let has_filters = self.offsets != [false; 2] || !self.deblocking.is_disabled;
        if picture.filters_across_slices && has_filters {
            self.filters_across = fields.flag();
        }
        Ok(())
    }
}
