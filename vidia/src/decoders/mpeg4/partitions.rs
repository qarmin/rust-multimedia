//! Video packets with data partitioning (section 6.2.5.2 of ISO/IEC 14496-2): what matters most comes first, so that
//! something is left of a damaged packet. A packet holds the types and vectors (of an intra picture the types and DC
//! coefficients) of all its macroblocks, a marker, which of their blocks are coded, and then the coefficients.

use super::{
    block::{BLOCKS, IntraMode, LUMA_BLOCKS},
    header::VopKind,
    motion::{Motion, Shape},
    vop::{
        Decoding, Fault, INTER_WITH_FOUR_VECTORS, INTER_WITH_QUANTIZER, INTRA, INTRA_WITH_QUANTIZER, Residual,
        STUFFING, Source, Status,
    },
};
use crate::decoders::common::interrupt;

/// Ends the first part of a packet in an intra picture, and in others.
const DC_MARKER: u32 = 0b110_1011_0000_0000_0001;
const DC_MARKER_BITS: u32 = 19;
const MOTION_MARKER: u32 = 0b1_1111_0000_0000_0001;
const MOTION_MARKER_BITS: u32 = 17;

struct IntraMacroblock {
    has_dc_codes: bool,
    predicts_ac: bool,
    dc_differences: [i32; BLOCKS],
}

enum Content {
    Intra(IntraMacroblock),
    Inter(Source),
    Skipped(Source),
}

/// What the first two parts of a packet say about a macroblock.
struct Macroblock {
    content: Content,
    changes_quantizer: bool,
    quantizer: i32,
    pattern: u8,
}

impl Decoding<'_> {
    pub(super) fn run_partitioned(&mut self) -> Result<(), Fault> {
        let mut first = 0;
        let mut first_fault = Ok(());
        while let Err((index, what)) = self.packets(first) {
            first_fault = first_fault.and(Err(what));
            let Some(next) = self.resume(index) else {
                return first_fault;
            };
            first = next;
        }
        first_fault.and(self.finish())
    }

    /// Decodes up to the end of the picture, or returns the macroblock that cannot be read and the reason.
    fn packets(&mut self, mut start: usize) -> Result<(), (usize, Fault)> {
        loop {
            if interrupt::requested() {
                return Err((start, interrupt::STOPPED));
            }
            let end = self.partitioned_packet(start)?;
            if end == self.states.len() {
                return Ok(());
            }
            // neighbours count as decoded from the first part on, but only the last one brings their samples
            self.states[end..].fill(Status::default());
            if !self.skip_marker() {
                return Err((end, "video packet without a marker behind it"));
            }
            self.start_packet(end).map_err(|fault| (end, fault))?;
            start = end;
        }
    }

    const fn place(&self, index: usize) -> (usize, usize) {
        (index % self.layer.columns(), index / self.layer.columns())
    }

    /// Decodes the packet that starts with this macroblock. Returns the one behind its last, or the first one that is
    /// missing with the reason.
    fn partitioned_packet(&mut self, start: usize) -> Result<usize, (usize, Fault)> {
        let mut macroblocks = self.read_types(start).map_err(|fault| (start, fault))?;
        for macroblock in &mut macroblocks {
            self.read_patterns(macroblock).map_err(|fault| (start, fault))?;
        }
        for (index, macroblock) in (start..).zip(&macroblocks) {
            self.read_coefficients(index, macroblock)
                .map_err(|fault| (index, fault))?;
            if self.bits.is_overread() {
                return Err((index, "end of the picture before its last macroblock"));
            }
        }
        Ok(start + macroblocks.len())
    }

    /// The first part and the marker behind it.
    fn read_types(&mut self, start: usize) -> Result<Vec<Macroblock>, Fault> {
        let (marker, marker_bits) = if self.vop.kind == VopKind::Intra {
            (DC_MARKER, DC_MARKER_BITS)
        } else {
            (MOTION_MARKER, MOTION_MARKER_BITS)
        };
        let mut macroblocks = Vec::new();
        while self.bits.peek(marker_bits) != marker {
            let index = start + macroblocks.len();
            if index == self.states.len() {
                return Err("marker behind the first part of a video packet");
            }
            self.states[index].packet = self.packet;
            if let Some(macroblock) = self.read_type(index)? {
                macroblocks.push(macroblock);
            }
            if self.bits.is_overread() {
                return Err("end of the picture in the first part of a video packet");
            }
        }
        self.bits.skip(marker_bits);
        if macroblocks.is_empty() {
            return Err("video packet without macroblocks");
        }
        Ok(macroblocks)
    }

    /// `None` for stuffing.
    fn read_type(&mut self, index: usize) -> Result<Option<Macroblock>, Fault> {
        let place = self.place(index);
        let is_intra_picture = self.vop.kind == VopKind::Intra;
        let mut macroblock = Macroblock {
            content: Content::Skipped(Source::Global),
            changes_quantizer: false,
            quantizer: self.quantizer,
            pattern: 0,
        };
        if !is_intra_picture && self.bits.flag() {
            if self.vop.kind == VopKind::Sprite {
                self.picture.motions[index] = self.global_motion(place);
            } else {
                self.picture.skipped[index] = true;
                macroblock.content = Content::Skipped(Source::Vectors([Some(Motion::default()), None]));
            }
            return Ok(Some(macroblock));
        }
        let codes = if is_intra_picture {
            &self.tables.intra_macroblocks
        } else {
            &self.tables.inter_macroblocks
        };
        let (kind, chroma_pattern) = codes.read(&mut self.bits).ok_or("type of a macroblock")?;
        if kind == STUFFING {
            return Ok(None);
        }
        macroblock.pattern = chroma_pattern;
        macroblock.changes_quantizer = matches!(kind, INTER_WITH_QUANTIZER | INTRA_WITH_QUANTIZER);
        macroblock.content = if matches!(kind, INTRA | INTRA_WITH_QUANTIZER) {
            let mut intra = IntraMacroblock {
                has_dc_codes: false,
                predicts_ac: false,
                dc_differences: [0; BLOCKS],
            };
            if is_intra_picture {
                self.read_quantizer_and_dc(&mut intra, macroblock.changes_quantizer)?;
                macroblock.quantizer = self.quantizer;
            }
            Content::Intra(intra)
        } else {
            let has_one_vector = kind != INTER_WITH_FOUR_VECTORS;
            Content::Inter(
                if self.vop.kind == VopKind::Sprite && has_one_vector && self.bits.flag() {
                    self.picture.motions[index] = self.global_motion(place);
                    Source::Global
                } else {
                    let shape = if has_one_vector { Shape::Whole } else { Shape::Quarters };
                    let motion = self.read_motion(shape, place)?;
                    self.picture.motions[index] = motion;
                    Source::Vectors([Some(motion), None])
                },
            )
        };
        Ok(Some(macroblock))
    }

    fn read_quantizer_and_dc(&mut self, intra: &mut IntraMacroblock, changes_quantizer: bool) -> Result<(), Fault> {
        intra.has_dc_codes = (self.quantizer as u32) < self.vop.dc_threshold;
        if changes_quantizer {
            self.read_quantizer_change();
        }
        if intra.has_dc_codes {
            for (block, difference) in intra.dc_differences.iter_mut().enumerate() {
                *difference = self.tables.blocks.read_dc(&mut self.bits, block < LUMA_BLOCKS)?;
            }
        }
        Ok(())
    }

    /// The second part.
    fn read_patterns(&mut self, macroblock: &mut Macroblock) -> Result<(), Fault> {
        let is_intra_picture = self.vop.kind == VopKind::Intra;
        if let Content::Skipped(_) = macroblock.content {
            return Ok(());
        }
        if let Content::Intra(intra) = &mut macroblock.content {
            intra.predicts_ac = self.bits.flag();
        }
        let luma = self
            .tables
            .luma_patterns
            .read(&mut self.bits)
            .ok_or("coded blocks of a macroblock")?;
        let luma = if let Content::Intra(intra) = &mut macroblock.content {
            if !is_intra_picture {
                self.read_quantizer_and_dc(intra, macroblock.changes_quantizer)?;
            }
            luma
        } else {
            if macroblock.changes_quantizer {
                self.read_quantizer_change();
            }
            15 - luma
        };
        if !is_intra_picture {
            macroblock.quantizer = self.quantizer;
        }
        macroblock.pattern |= luma << 2;
        Ok(())
    }

    /// The last part.
    fn read_coefficients(&mut self, index: usize, macroblock: &Macroblock) -> Result<(), Fault> {
        let place = self.place(index);
        self.quantizer = macroblock.quantizer;
        match &macroblock.content {
            Content::Intra(intra) => {
                let mode = IntraMode {
                    quantizer: macroblock.quantizer,
                    has_dc_codes: intra.has_dc_codes,
                    known_dc: None,
                    predicts_ac: intra.predicts_ac,
                    alternate_scan: self.vop.alternate_scan,
                };
                let differences = Some(&intra.dc_differences);
                self.intra_blocks((index, place), macroblock.pattern, false, mode, differences)
            }
            Content::Inter(source) | Content::Skipped(source) => {
                let residual = Residual {
                    pattern: macroblock.pattern,
                    in_fields: false,
                };
                self.reconstruct(place, source, &residual)
            }
        }
    }
}
