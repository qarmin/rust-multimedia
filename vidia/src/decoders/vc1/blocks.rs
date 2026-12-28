//! Coefficients of the blocks of a macroblock on their way into the picture.

use super::{
    coefficients::{Coding, Edges, IntraBlock, Neighbors, Scans, read_part},
    frame::Coding as PictureCoding,
    header::{Parsed, malformed},
    macroblock::{Residual, SliceDecoder},
    picture::{QuantizerPlan, Smoothing},
    tables::TransformChoice,
    transform::{self, Transform},
    workspace::{BLOCKS, LUMA_BLOCKS},
};
use crate::decoders::common::blocks::Block;

impl<'a> SliceDecoder<'a> {
    /// Nothing is added to the prediction.
    pub(super) fn no_blocks(&mut self) {
        for block in 0..BLOCKS {
            self.work.set_edges(self.place, block, Edges::NONE);
        }
    }

    /// Position of a block in its plane, and the distance of its lines.
    const fn block_place(&self, block: usize, has_field_transform: bool) -> (usize, (usize, usize), usize) {
        let (x, y) = self.place;
        match block {
            4 | 5 => (block - LUMA_BLOCKS + 1, (8 * x, 8 * y), 1),
            _ if has_field_transform => (0, (16 * x + block % 2 * 8, 16 * y + block / 2), 2),
            _ => (0, (16 * x + block % 2 * 8, 16 * y + block / 2 * 8), 1),
        }
    }

    /// Reads all blocks and puts them into the picture.
    pub(super) fn blocks(&mut self, residual: Residual) -> Parsed<()> {
        let mut choice = residual.transform;
        let index = self.index();
        for block in 0..BLOCKS {
            let is_coded = residual.pattern >> (BLOCKS - 1 - block) & 1 != 0;
            if self.work.macroblocks[index].is_intra(block) {
                self.intra_block(block, is_coded, residual)?;
                continue;
            }
            self.work.set_edges(self.place, block, Edges::NONE);
            if is_coded {
                self.inter_block(block, residual, &mut choice)?;
            }
        }
        Ok(())
    }

    fn coding(&self, set: usize, scan: &'static [u8]) -> Coding<'a> {
        const LAST_FINE: i32 = 7;
        let is_fine = self.picture.quantizer <= LAST_FINE || self.picture.quantizer_plan != QuantizerPlan::Constant;
        Coding {
            table: &self.tables.coefficients[self.picture.coefficient_tables[set]],
            scan,
            is_fine,
        }
    }

    fn intra_block(&mut self, block: usize, is_coded: bool, residual: Residual) -> Parsed<()> {
        const MIDDLE: i32 = 128;
        let is_chroma = block >= LUMA_BLOCKS;
        let is_picture_intra = self.picture.kind.is_intra();
        let is_interlaced = self.picture.coding == PictureCoding::InterlacedFrame;
        let smooths = !matches!(self.picture.smoothing, Smoothing::None);
        let scans = Scans::new(
            self.sequence.profile,
            is_interlaced || self.picture.coding == PictureCoding::Fields && !is_picture_intra,
        );
        // the luma set only counts for luma
        let coding = self.coding(usize::from(is_chroma), scans.whole());
        let uses_default_dc = !self.is_advanced() && is_picture_intra && !smooths;
        let [left, top_left, top] = self.work.edges_around(self.place, block, self.first_row);
        let intra = IntraBlock {
            is_chroma,
            is_coded,
            predicts_ac: residual.predicts_ac,
            dc_table: self.picture.dc_table,
            quantizer: residual.quantizer,
            uses_default_dc,
            has_directed_scan: if is_interlaced {
                residual.predicts_ac && (left.is_intra() || top.is_intra())
            } else {
                is_picture_intra
            },
            coding,
        };
        let neighbors = Neighbors {
            left: &left,
            top_left: &top_left,
            top: &top,
        };
        let mut values: Block = [0; 64];
        let edges = intra.read(&mut self.bits, self.tables, &mut self.sizes, &neighbors, &mut values)?;
        self.work.set_edges(self.place, block, edges);
        if !self.has_samples() {
            return Ok(());
        }
        transform::inverse(&mut values, Transform::Whole.parts()[0]);
        if !uses_default_dc {
            for value in &mut values {
                *value += MIDDLE;
            }
        }
        let index = self.index();
        self.work.macroblocks[index].coded[block] = if is_coded { 0b1111 } else { 0 };
        let has_field_transform = self.work.macroblocks[index].has_field_transform;
        let (plane, (x, y), step) = self.block_place(block, has_field_transform);
        let width = self.planes[plane].width;
        for (row, values) in values.as_chunks::<8>().0.iter().enumerate() {
            let start = (y + row * step) * width + x;
            if smooths {
                // smoothing comes before the lines go to their fields
                let (_, (x, y), _) = self.block_place(block, false);
                let start = (y + row) * width + x;
                let wide = &mut self.work.unlimited[plane][start..start + 8];
                wide.iter_mut().zip(values).for_each(|(wide, &value)| {
                    *wide = value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                });
            }
            let samples = &mut self.planes[plane].samples[start..start + 8];
            samples
                .iter_mut()
                .zip(values)
                .for_each(|(sample, &value)| *sample = value.clamp(0, 255) as u8);
        }
        Ok(())
    }

    fn inter_block(&mut self, block: usize, residual: Residual, choice: &mut Option<TransformChoice>) -> Parsed<()> {
        const OTHER_TABLES: usize = 1;
        let is_interlaced = self.picture.coding != PictureCoding::Progressive;
        let scans = Scans::new(self.sequence.profile, is_interlaced);
        let (transform, quarters) = self.divide(choice)?;
        let coding = self.coding(OTHER_TABLES, scans.whole()).with_scan(scans, transform);
        let mut values: Block = [0; 64];
        for part in transform.parts() {
            if quarters & part.quarters != 0 {
                read_part(
                    &mut self.bits,
                    coding,
                    &mut self.sizes,
                    *part,
                    residual.quantizer,
                    &mut values,
                )?;
                if self.has_samples() {
                    transform::inverse(&mut values, *part);
                }
            }
        }
        if !self.has_samples() {
            return Ok(());
        }
        let index = self.index();
        let info = &mut self.work.macroblocks[index];
        info.transforms[block] = transform;
        info.coded[block] = quarters;
        let has_field_transform = info.has_field_transform;
        let (plane, (x, y), step) = self.block_place(block, has_field_transform);
        let width = self.planes[plane].width;
        for (row, values) in values.as_chunks::<8>().0.iter().enumerate() {
            let start = (y + row * step) * width + x;
            let samples = &mut self.planes[plane].samples[start..start + 8];
            for (sample, &value) in samples.iter_mut().zip(values) {
                *sample = (i32::from(*sample) + value).clamp(0, 255) as u8;
            }
        }
        Ok(())
    }

    /// Transform of the next coded inter block and which quarters have coefficients.
    fn divide(&mut self, choice: &mut Option<TransformChoice>) -> Parsed<(Transform, u8)> {
        const ALL: u8 = 0b1111;
        let group = self.transform_group();
        let (transform, parts) = if let Some(transform) = self.picture.transform {
            (transform, 0)
        } else if let Some(first) = choice.take() {
            // later blocks have a choice of their own or repeat the transform without the parts
            if !first.is_per_block {
                *choice = Some(TransformChoice { parts: 0, ..first });
            }
            (first.transform, first.parts)
        } else {
            let Some(own) = self.tables.block_transforms[group].read(&mut self.bits) else {
                return malformed("VC-1 transform");
            };
            // early encoders told the parts again
            (own.transform, if self.tools.is_early { 0 } else { own.parts })
        };
        if transform == Transform::Quarters {
            let Some(index) = self.tables.quarter_patterns[group].read(&mut self.bits) else {
                return malformed("VC-1 pattern of a block");
            };
            return Ok((transform, index + 1));
        }
        if transform == Transform::Whole {
            return Ok((transform, ALL));
        }
        let parts = match parts {
            0 if !self.bits.flag() => 0b11,
            0 if self.bits.flag() => 0b10,
            0 => 0b01,
            known => known,
        };
        let [first, second] = transform.parts() else {
            return Ok((transform, ALL));
        };
        let quarters = |is_coded: bool, quarters: u8| if is_coded { quarters } else { 0 };
        Ok((
            transform,
            quarters(parts & 0b10 != 0, first.quarters) | quarters(parts & 0b01 != 0, second.quarters),
        ))
    }
}
