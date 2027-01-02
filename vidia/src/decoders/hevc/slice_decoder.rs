//! The coding tree blocks of a slice segment, ITU-T H.265 clauses 7.3.8.1 to 7.3.8.3.

use crate::decoders::{
    common::{Shade, interrupt},
    hevc::{
        arithmetic::{ArithmeticDecoder, Contexts},
        context_tables::context,
        edges::FilteredBorders,
        fault::{Fault, Outcome, ensure},
        format::Format,
        layout::Layout,
        picture::{BlockState, EdgeClass, LOG2_CELL, ListEntry, Offsets, SliceFilter, Work},
        picture_filter::PictureFilter,
        picture_set::{PictureExtension, PictureSet},
        residual::ResidualTools,
        scratch::Scratch,
        screen_content::Color,
        sequence::Sequence,
        slice_header::{SliceHeader, SliceKind},
        unit::PartEnd,
    },
};

/// The fault of a slice that goes on where the picture is over.
pub const HAS_MORE: &str = "HEVC slice behind the end of its picture";

/// Everything around a slice that does not change while it is decoded.
pub struct SliceContext<'a, F: Format> {
    pub sequence: &'a Sequence,
    pub set: &'a PictureSet,
    pub extension: &'a PictureExtension,
    pub layout: &'a Layout,
    pub header: &'a SliceHeader,
    /// Raster address of the first block of the slice, not of the segment.
    pub address: usize,
    pub most_rows: usize,
    /// Picture order count.
    pub order: i32,
    pub lists: [&'a [ListEntry<F>]; 2],
    /// Skipped units are not predicted but filled.
    pub shade: Option<Shade>,
}

/// Goes on from one segment of a picture to the next.
#[derive(Default)]
pub struct Carried {
    /// Behind the segment before, for one that depends on it, and its number in the order of decoding.
    pub contexts: Option<(Contexts, usize)>,
    pub qp: i32,
    /// Behind the second block of the row above.
    pub row_contexts: Option<Contexts>,
}

/// Neighbours of the current tree block that belong to the same slice and tile.
#[derive(Clone, Copy, Default)]
pub struct Neighbours {
    pub left: bool,
    pub above: bool,
    pub above_left: bool,
    pub above_right: bool,
}

/// QP and what it follows from, clause 8.6.1.
#[derive(Clone, Copy, Default)]
pub struct QpState {
    /// `QpY`
    pub luma: i32,
    /// Of the last coding unit before the current group.
    pub previous: i32,
    pub predicted: i32,
    pub is_delta_coded: bool,
    pub is_choice_coded: bool,
    /// `CuQpOffsetCb` and `CuQpOffsetCr`
    pub chroma_choice: [i32; 2],
}

pub struct SliceDecoder<'a, F: Format> {
    pub slice: SliceContext<'a, F>,
    pub arithmetic: ArithmeticDecoder<'a>,
    pub work: &'a mut Work<F>,
    pub scratch: &'a mut Scratch<F>,
    pub tools: ResidualTools,
    /// Position of the current tree block, in blocks and in luma samples.
    pub column: usize,
    pub row: usize,
    pub neighbours: Neighbours,
    pub filtered: FilteredBorders,
    /// Whether all references are shown before the picture, `NoBackwardPredFlag`.
    pub has_no_later_reference: bool,
    /// Whether the picture refers to itself and also exists behind the filters.
    pub has_two_versions: bool,
    /// Whether the current transform unit has the residual of other colors.
    pub has_transformed_colors: bool,
    pub qp: QpState,
}

/// Bits of a coordinate in units with zeros between them.
const SPREAD: [u8; 16] = {
    let mut table = [0; 16];
    let mut value = 0;
    while value < 16 {
        table[value] = (value & 1 | (value & 2) << 1 | (value & 4) << 2 | (value & 8) << 3) as u8;
        value += 1;
    }
    table
};

/// Order of decoding inside a tree block, for a position in luma samples.
#[inline]
pub const fn z_order(x: usize, y: usize) -> u32 {
    SPREAD[x >> 2 & 15] as u32 | (SPREAD[y >> 2 & 15] as u32) << 1
}

pub const fn context_kind(header: &SliceHeader) -> usize {
    match (header.kind, header.uses_other_contexts) {
        (SliceKind::Intra, _) => 0,
        (SliceKind::Forward, false) | (SliceKind::Bidirectional, true) => 1,
        _ => 2,
    }
}

/// Clause 9.3.2.3
fn first_colors<F: Format>(slice: &SliceContext<'_, F>) -> Outcome<Vec<Color>> {
    let screen = &slice.sequence.screen;
    let Some(palette) = screen.palette else {
        return Ok(Vec::new());
    };
    let colors = slice.extension.screen.first_colors.as_ref();
    let colors = colors.unwrap_or(&screen.first_colors);
    ensure(colors.len() <= palette.most_predicted, "palette of an HEVC picture")?;
    Ok(colors.clone())
}

impl<'a, F: Format> SliceDecoder<'a, F> {
    /// Decodes a segment from its first block at the raster address `start`. `filter` learns of every finished block.
    pub fn decode(
        slice: SliceContext<'a, F>,
        (payload, data, part_ends): (&'a [u8], usize, &[PartEnd]),
        (start, is_dependent): (usize, bool),
        carried: &mut Carried,
        (work, scratch): (&'a mut Work<F>, &'a mut Scratch<F>),
        filter: &mut PictureFilter<F>,
    ) -> Outcome<()> {
        let layout = slice.layout;
        let mut index = layout.order[start] as usize;
        let mut fresh = Contexts::new(context_kind(slice.header), slice.header.qp);
        fresh.colors = first_colors(&slice)?;
        let contexts = if is_dependent {
            match carried.contexts.take() {
                Some((contexts, next)) if next == index => contexts,
                _ => return Err(Fault::Invalid("HEVC slice segment without the one before")),
            }
        } else {
            carried.qp = slice.header.qp;
            fresh.clone()
        };
        let set = slice.set;
        let range = &slice.sequence.range;
        let tools = ResidualTools {
            hides_signs: set.hides_signs,
            implicit_rdpcm: range.implicit_rdpcm,
            explicit_rdpcm: range.explicit_rdpcm,
            single_skip_context: range.single_skip_context,
            persistent_rice: range.persistent_rice,
            aligned_bypass: range.aligned_bypass,
            log2_largest_skipped: set.skips_transforms.then_some(slice.extension.log2_largest_skipped),
        };
        if !is_dependent {
            let filter = SliceFilter::new(slice.address, slice.header);
            work.slices.push(filter);
        }
        let order = slice.order;
        let mut references = slice.lists.iter().copied().flatten();
        let has_no_later_reference = references.all(|entry| entry.picture.order <= order);
        let mut decoder = Self {
            has_no_later_reference,
            has_two_versions: slice.extension.has_two_versions(set, slice.sequence),
            has_transformed_colors: false,
            slice,
            arithmetic: ArithmeticDecoder::new(payload, data, contexts)?,
            work,
            scratch,
            tools,
            column: 0,
            row: 0,
            neighbours: Neighbours::default(),
            filtered: FilteredBorders::default(),
            qp: QpState {
                luma: carried.qp,
                previous: carried.qp,
                ..QpState::default()
            },
        };
        let mut part_ends = part_ends.iter();
        let mut has_other_lengths = false;
        loop {
            let raster = layout.raster[index] as usize;
            let (column, row) = (raster % layout.columns, raster / layout.columns);
            let starts_tile = index == 0 || layout.tile[raster] != layout.tile[layout.raster[index - 1] as usize];
            let starts_row = set.has_wavefronts && layout.starts_column(column);
            if layout.starts_column(column) && interrupt::requested() {
                return Err(Fault::Invalid(interrupt::STOPPED));
            }
            ensure(row < decoder.slice.most_rows, HAS_MORE)?;
            decoder.enter(column, row)?;
            if starts_tile || starts_row {
                decoder.qp.previous = decoder.slice.header.qp;
                // the block above to the right is the one whose contexts were kept
                let kept = if starts_tile || !decoder.neighbours.above_right {
                    None
                } else {
                    carried.row_contexts.clone()
                };
                decoder.arithmetic.contexts = match kept {
                    Some(contexts) => contexts,
                    None => fresh.clone(),
                };
            }
            let result = decoder.decode_block();
            let cut = decoder.arithmetic.cut();
            let is_end = decoder.arithmetic.terminate();
            if let Err(fault) = result.and_then(|()| decoder.arithmetic.check()) {
                decoder.work.blocks[raster].slice = 0;
                return Err(fault);
            }
            filter.block_done(&decoder.slice, decoder.work, (column, row));
            if set.has_wavefronts && column > 0 && layout.starts_column(column - 1) {
                carried.row_contexts = Some(decoder.arithmetic.contexts.clone());
            }
            index += 1;
            if !decoder.work.has_samples {
                decoder.work.cuts.push((index as u32, cut));
                if decoder.slice.header.kind == SliceKind::Intra {
                    let state = decoder.state();
                    decoder.work.states.push(state);
                }
            }
            if is_end {
                decoder.arithmetic.finish()?;
                break;
            }
            let Some(&next) = layout.raster.get(index) else {
                return Err(Fault::Invalid(HAS_MORE));
            };
            let next = next as usize;
            let changes_tile = layout.tile[next] != layout.tile[raster];
            if changes_tile || set.has_wavefronts && layout.starts_column(next % layout.columns) {
                ensure(decoder.arithmetic.terminate(), "end of a part of an HEVC slice")?;
                let position = decoder.arithmetic.finish_part()?;
                has_other_lengths |= part_ends.next().is_some_and(|end| !end.is_at(position));
                decoder.arithmetic.start(position)?;
            }
        }
        carried.qp = decoder.qp.previous;
        carried.contexts = Some((decoder.arithmetic.contexts, index));
        // the blocks are kept, as nothing else is wrong with them
        ensure(!has_other_lengths, "length of a part of an HEVC slice")
    }

    /// Moves to a tree block and looks at its neighbours.
    fn enter(&mut self, column: usize, row: usize) -> Outcome<()> {
        let layout = self.slice.layout;
        let raster = row * layout.columns + column;
        ensure(self.work.blocks[raster].slice == 0, "HEVC slices on top of each other")?;
        let (work, address) = (&*self.work, self.slice.address as u32);
        let is_known = |exists: bool, before: usize| {
            exists && {
                let other = raster - before;
                let slice = work.blocks[other].slice;
                slice > 0
                    && work.slices[usize::from(slice) - 1].address == address
                    && layout.tile[other] == layout.tile[raster]
            }
        };
        self.neighbours = Neighbours {
            left: is_known(column > 0, 1),
            above: is_known(row > 0, layout.columns),
            above_left: is_known(row > 0 && column > 0, layout.columns + 1),
            above_right: is_known(row > 0 && column + 1 < layout.columns, layout.columns.wrapping_sub(1)),
        };
        let crosses_tiles = self.slice.set.tiles.as_ref().is_none_or(|tiles| tiles.filters_across);
        let is_filtered = |exists: bool, before: usize| {
            exists && {
                let other = raster - before;
                let slice = work.blocks[other].slice;
                let is_same_slice = slice > 0 && work.slices[usize::from(slice) - 1].address == address;
                (is_same_slice || self.slice.header.filters_across)
                    && (crosses_tiles || layout.tile[other] == layout.tile[raster])
            }
        };
        let is_enabled = !self.slice.header.deblocking.is_disabled;
        self.filtered = FilteredBorders {
            inside: is_enabled,
            left: is_enabled && is_filtered(column > 0, 1),
            above: is_enabled && is_filtered(row > 0, layout.columns),
        };
        self.column = column;
        self.row = row;
        self.work.reach_row(self.slice.sequence, row);
        self.work.blocks[raster].slice =
            u16::try_from(self.work.slices.len()).map_err(|_| Fault::Unsupported("with that many slices"))?;
        Ok(())
    }

    /// Behind the current tree block.
    fn state(&self) -> BlockState {
        let sequence = self.slice.sequence;
        let log2_ctb = sequence.log2_ctb;
        let (x, y) = (self.column << log2_ctb, self.row << log2_ctb);
        let right = (x + (1 << log2_ctb)).min(sequence.width as usize) - 1;
        let below = (y + (1 << log2_ctb)).min(sequence.height as usize) - 1;
        let place = |index: usize| index << LOG2_CELL;
        BlockState {
            contexts: self.arithmetic.contexts.clone(),
            right: std::array::from_fn(|index| {
                let y = (y + place(index)).min(below);
                let mode = self.work.modes[self.work.unit_at(right, y)];
                (mode, self.work.trees[self.work.cell_at(right, y)])
            }),
            below: std::array::from_fn(|index| {
                let x = (x + place(index)).min(right);
                self.work.trees[self.work.cell_at(x, below)]
            }),
        }
    }

    fn decode_block(&mut self) -> Outcome<()> {
        let log2_ctb = self.slice.sequence.log2_ctb;
        if self.slice.header.offsets != [false; 2] {
            self.parse_offsets();
        }
        let (x, y) = (self.column << log2_ctb, self.row << log2_ctb);
        self.decode_tree(x, y, log2_ctb, 0)?;
        self.keep_last_row(x, y);
        Ok(())
    }

    /// Whether the unit at the second position was decoded before the current one and belongs to the same slice and
    /// tile, clause 6.4.1.
    #[inline]
    pub fn is_available(&self, x: usize, y: usize, other_x: isize, other_y: isize) -> bool {
        if other_x < 0 || other_y < 0 {
            return false;
        }
        let (other_x, other_y) = (other_x as usize, other_y as usize);
        let sequence = self.slice.sequence;
        if other_x >= sequence.width as usize || other_y >= sequence.height as usize {
            return false;
        }
        let (column, row) = (other_x >> sequence.log2_ctb, other_y >> sequence.log2_ctb);
        if row == self.row {
            if column == self.column {
                z_order(other_x, other_y) <= z_order(x, y)
            } else {
                column + 1 == self.column && self.neighbours.left
            }
        } else if row + 1 == self.row {
            if column == self.column {
                self.neighbours.above
            } else if column + 1 == self.column {
                self.neighbours.above_left
            } else {
                column == self.column + 1 && self.neighbours.above_right
            }
        } else {
            false
        }
    }

    /// Keeps the samples that the filters below will change before the next row predicts from them.
    fn keep_last_row(&mut self, x: usize, y: usize) {
        if !self.work.has_samples {
            return;
        }
        let sequence = self.slice.sequence;
        let side = 1_usize << sequence.log2_ctb;
        let end = (y + side).min(sequence.height as usize);
        for (plane, kept) in self.work.planes.iter().zip(&mut self.work.last_rows) {
            let size = plane.size;
            if size.width == 0 {
                continue;
            }
            let start = x >> size.across;
            let stop = ((x + side) >> size.across).min(size.width);
            let from = ((end >> size.down) - 1) * plane.stride;
            let to = self.row * plane.stride;
            kept[to + start..to + stop].copy_from_slice(&plane.samples[from + start..from + stop]);
        }
    }

    /// `sao()`, clauses 7.3.8.3 and 7.4.9.3.
    fn parse_offsets(&mut self) {
        let raster = self.row * self.slice.layout.columns + self.column;
        if self.neighbours.left && self.arithmetic.bin(context::SAO_MERGE) {
            self.work.blocks[raster].offsets = self.work.blocks[raster - 1].offsets;
            return;
        }
        if self.neighbours.above && self.arithmetic.bin(context::SAO_MERGE) {
            self.work.blocks[raster].offsets = self.work.blocks[raster - self.slice.layout.columns].offsets;
            return;
        }
        let mut offsets = [Offsets::None; 3];
        let [has_luma, has_chroma] = self.slice.header.offsets;
        if has_luma {
            offsets[0] = self.parse_plane_offsets(0, None);
        }
        if has_chroma {
            offsets[1] = self.parse_plane_offsets(1, None);
            offsets[2] = self.parse_plane_offsets(2, Some(offsets[1]));
        }
        self.work.blocks[raster].offsets = offsets;
    }

    /// Both chroma planes share the kind and the direction, `shared` has those of the first one.
    fn parse_plane_offsets(&mut self, plane: usize, shared: Option<Offsets>) -> Offsets {
        const CLASSES: [EdgeClass; 4] = [
            EdgeClass::Horizontal,
            EdgeClass::Vertical,
            EdgeClass::Falling,
            EdgeClass::Rising,
        ];
        let has_bands = match shared {
            Some(Offsets::None) => return Offsets::None,
            Some(shared) => matches!(shared, Offsets::Bands(..)),
            None if !self.arithmetic.bin(context::SAO_KIND) => return Offsets::None,
            None => !self.arithmetic.bypass(),
        };
        let kind = usize::from(plane > 0);
        let depth = self.slice.sequence.depths[kind];
        let scale = self.slice.extension.log2_offset_scales[kind];
        let highest = (1 << (depth.min(10) - 5)) - 1;
        let arithmetic = &mut self.arithmetic;
        let mut values = [0_i16; 4];
        for value in &mut values {
            *value = (0..highest).find(|_| !arithmetic.bypass()).unwrap_or(highest);
        }
        if has_bands {
            for value in &mut values {
                if *value != 0 && arithmetic.bypass() {
                    *value = -*value;
                }
            }
            let first = arithmetic.bypass_bits(5) as u8;
            Offsets::Bands(first, values.map(|value| value << scale))
        } else {
            values[2] = -values[2];
            values[3] = -values[3];
            let class = match shared {
                Some(Offsets::Edges(class, _)) => class,
                _ => CLASSES[arithmetic.bypass_bits(2) as usize],
            };
            Offsets::Edges(class, values.map(|value| value << scale))
        }
    }
}
