//! Settings of an encoder for HEVC as far as the parameter sets tell them, and writing these sets.

use crate::decoders::{
    common::bit_writer::{BitWriter, escape},
    hevc::reference_set::{Entry, ReferenceSet},
};

/// Quantiser in the picture parameter set that takes no bits, which most encoders write.
pub(super) const USUAL_QP: i32 = 26;
/// Added to the quantiser of chroma in 4:4:4 by x265, the encoder of nearly all such files.
const CHROMA_OFFSET_OF_444: i32 = 6;
/// Among the formats of chroma.
pub(super) const MONOCHROME: u32 = 0;
const ANNOUNCED_PICTURES: u32 = 16;
const EXTENDED_FORMATS: u32 = 4;

/// Sizes of the blocks as logarithms, and how deep transforms of intra blocks are split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Blocks {
    pub(super) tree: u32,
    pub(super) smallest_coding: u32,
    pub(super) largest_transform: u32,
    pub(super) depth_intra: u32,
    pub(super) hides_signs: bool,
    /// How deep areas with a quantiser of their own are, `None` when it never changes.
    pub(super) qp_depth: Option<u32>,
    pub(super) skips_transforms: bool,
}

/// What is in the header of every slice besides that which depends on its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "independent flags of the format")]
pub(super) struct HeaderFields {
    pub(super) has_offsets: bool,
    /// The places of parts that can be decoded side by side: rows of tree blocks, or tiles.
    pub(super) has_parts: bool,
    pub(super) filters_across: bool,
    pub(super) overrides_deblocking: bool,
    pub(super) has_chroma_offsets: bool,
}

impl HeaderFields {
    pub(super) const USUAL: Self = Self {
        has_offsets: true,
        has_parts: false,
        filters_across: true,
        overrides_deblocking: false,
        has_chroma_offsets: false,
    };
}

/// Pictures that a slice refers to by a number, as distances to the picture itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StoredReferences {
    /// Every slice describes them itself.
    None,
    Previous,
    /// Encoders of Qualcomm have a second choice with none at all.
    PreviousOrNone,
    /// The four before in the first choice and one more in each behind it, as `VideoToolbox` writes without reordering.
    UpToFour,
}

impl StoredReferences {
    /// How many pictures right before each choice has.
    const fn counts(self) -> &'static [i32] {
        match self {
            Self::None => &[],
            Self::Previous => &[1],
            Self::PreviousOrNone => &[1, 0],
            Self::UpToFour => &[4, 1, 2, 3],
        }
    }
}

/// How the picture is cut into tiles, which is all in columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tiles {
    /// So many samples wide, the last one takes the rest.
    Wide(u32),
    /// So many of about the same width.
    Even(u32),
}

impl Tiles {
    const fn columns(self, picture_width: u32) -> u32 {
        match self {
            Self::Wide(width) => picture_width.div_ceil(width),
            Self::Even(count) => count,
        }
    }
}

/// What only slices need that are predicted from other pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "independent flags of the format")]
pub(super) struct Prediction {
    pub(super) order_bits: u32,
    pub(super) references: StoredReferences,
    pub(super) has_long_term: bool,
    pub(super) has_temporal_motion: bool,
    pub(super) active: [u32; 2],
    pub(super) modifies_lists: bool,
    pub(super) has_context_choice: bool,
    pub(super) weights: [bool; 2],
    pub(super) has_asymmetric: bool,
    pub(super) depth_inter: u32,
}

impl Prediction {
    /// Those of a stream whose key pictures alone are looked at.
    pub(super) const USUAL: Self = Self {
        order_bits: 8,
        references: StoredReferences::None,
        has_long_term: false,
        has_temporal_motion: true,
        active: [1, 1],
        modifies_lists: false,
        has_context_choice: false,
        weights: [false, false],
        has_asymmetric: false,
        depth_inter: 0,
    };
}

/// What changes samples but not the way slices are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "independent flags of the format")]
pub(super) struct Samples {
    /// Coefficients are scaled by the matrices of the standard.
    pub(super) has_matrices: bool,
    pub(super) smooths_strongly: bool,
    pub(super) constrains_intra: bool,
    pub(super) chroma_offsets: [i32; 2],
    pub(super) log2_parallel_merge: u32,
    pub(super) leaves_edges: bool,
    /// Of beta and tc, as they are written.
    pub(super) filter_offsets: [i32; 2],
}

impl Samples {
    pub(super) const USUAL: Self = Self {
        has_matrices: false,
        smooths_strongly: true,
        constrains_intra: false,
        chroma_offsets: [0; 2],
        log2_parallel_merge: 2,
        leaves_edges: false,
        filter_offsets: [0; 2],
    };

    /// What `VideoToolbox` writes, the encoder of iPhones and Macs.
    const fn of_apple(depth: u32) -> Self {
        const CR_OFFSET_OF_10_BITS: i32 = -12;
        Self {
            has_matrices: true,
            smooths_strongly: false,
            chroma_offsets: [0, if depth > 8 { CR_OFFSET_OF_10_BITS } else { 0 }],
            ..Self::USUAL
        }
    }

    pub(super) const fn of_format(chroma_format: u32) -> Self {
        let offset = if chroma_format == 3 { CHROMA_OFFSET_OF_444 } else { 0 };
        Self {
            chroma_offsets: [offset; 2],
            ..Self::USUAL
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Settings {
    /// Shown size.
    pub(super) size: (u32, u32),
    /// Otherwise the height is one that is certainly too large.
    pub(super) is_height_known: bool,
    /// The coded size is a multiple of this.
    pub(super) alignment: u32,
    pub(super) chroma_format: u32,
    pub(super) depth: u32,
    pub(super) blocks: Blocks,
    pub(super) initial_qp: i32,
    /// Without them the parts of a slice are its rows.
    pub(super) tiles: Option<Tiles>,
    pub(super) header: HeaderFields,
    pub(super) prediction: Prediction,
    pub(super) samples: Samples,
    /// Pictures that are decoded before one that is shown earlier.
    pub(super) reordered: u32,
    pub(super) temporal_layers: u32,
}

impl Settings {
    pub(super) fn coded_size(&self) -> (u32, u32) {
        let step = self.alignment.max(1 << self.blocks.smallest_coding);
        (self.size.0.next_multiple_of(step), self.size.1.next_multiple_of(step))
    }

    /// Whether the headers are those that `VideoToolbox` writes. Together no other known encoder has these.
    const fn is_of_apple(&self) -> bool {
        const ORDER_BITS: u32 = 11;
        const TREE: u32 = 5;
        self.prediction.order_bits == ORDER_BITS
            && self.blocks.tree == TREE
            && self.chroma_format == 1
            && self.has_wavefronts()
            && !self.header.filters_across
            && !self.blocks.hides_signs
    }

    /// With the samples to begin with that the encoder mostly writes.
    pub(super) const fn with_usual_samples(self) -> Self {
        let samples = if self.is_of_apple() {
            Samples::of_apple(self.depth)
        } else {
            self.samples
        };
        Self { samples, ..self }
    }

    /// Every row of tree blocks is a part of its own.
    pub(super) const fn has_wavefronts(&self) -> bool {
        self.header.has_parts && self.tiles.is_none()
    }

    pub(super) const fn tile_columns(&self) -> Option<u32> {
        match self.tiles {
            Some(tiles) => Some(tiles.columns(self.size.0)),
            None => None,
        }
    }

    /// Profile, compatibility and level.
    fn write_profile(&self, bits: &mut BitWriter) {
        const MAIN: u32 = 1;
        const MAIN_10: u32 = 2;
        /// 6.2, as only the sizes of the buffers follow from it.
        const LEVEL: u32 = 186;
        const RESERVED_BITS: u32 = 43 + 1;
        let profile = match (self.chroma_format, self.depth) {
            (1, 8) => MAIN,
            (1, 10) => MAIN_10,
            _ => EXTENDED_FORMATS,
        };
        bits.u(2, 0).u(1, 0).u(5, profile);
        for number in 0..32 {
            let is_compatible = number == profile || profile == MAIN && number == MAIN_10;
            bits.u(1, u32::from(is_compatible));
        }
        // progressive, not interlaced, no packed frames, only frames
        bits.u(4, 0b1001);
        for _ in 0..RESERVED_BITS {
            bits.u(1, 0);
        }
        bits.u(8, LEVEL);
        if self.temporal_layers > 1 {
            // neither profile nor level for each of the lower layers
            bits.u(2 * 8, 0);
        }
    }

    /// Their number, and that one can switch to a higher one anywhere, which has to be said of a single one.
    fn write_layers(&self, bits: &mut BitWriter) {
        bits.u(3, self.temporal_layers - 1)
            .u(1, u32::from(self.temporal_layers == 1));
    }

    fn write_buffering(&self, bits: &mut BitWriter) {
        // the same for all layers
        bits.u(1, 0).ue(ANNOUNCED_PICTURES - 1).ue(self.reordered).ue(0);
    }

    fn video_set(&self) -> Vec<u8> {
        let mut bits = BitWriter::default();
        bits.u(4, 0).u(2, 0b11).u(6, 0);
        self.write_layers(&mut bits);
        bits.u(16, 0xFFFF);
        self.write_profile(&mut bits);
        self.write_buffering(&mut bits);
        // one layer, no times, no extension
        bits.u(6, 0).ue(0).u(1, 0).u(1, 0);
        unit(0x40, &mut bits)
    }

    fn sequence_set(&self) -> Vec<u8> {
        const SMALLEST_TRANSFORM: u32 = 2;
        let mut bits = BitWriter::default();
        bits.u(4, 0);
        self.write_layers(&mut bits);
        self.write_profile(&mut bits);
        let (width, height) = self.coded_size();
        bits.ue(0).ue(self.chroma_format);
        if self.chroma_format == 3 {
            bits.u(1, 0);
        }
        bits.ue(width).ue(height);
        let steps = match self.chroma_format {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        };
        let cut = ((width - self.size.0) / steps.0, (height - self.size.1) / steps.1);
        bits.u(1, u32::from(cut != (0, 0)));
        if cut != (0, 0) {
            bits.ue(0).ue(cut.0).ue(0).ue(cut.1);
        }
        bits.ue(self.depth - 8).ue(self.depth - 8);
        bits.ue(self.prediction.order_bits - 4);
        self.write_buffering(&mut bits);
        let blocks = &self.blocks;
        bits.ue(blocks.smallest_coding - 3)
            .ue(blocks.tree - blocks.smallest_coding)
            .ue(SMALLEST_TRANSFORM - 2)
            .ue(blocks.largest_transform - SMALLEST_TRANSFORM)
            .ue(self.prediction.depth_inter)
            .ue(blocks.depth_intra);
        bits.u(1, u32::from(self.samples.has_matrices));
        if self.samples.has_matrices {
            bits.u(1, 0);
        }
        // no samples without coding
        bits.u(1, u32::from(self.prediction.has_asymmetric))
            .u(1, u32::from(self.header.has_offsets))
            .u(1, 0);
        self.write_stored_references(&mut bits);
        bits.u(1, u32::from(self.prediction.has_long_term));
        if self.prediction.has_long_term {
            bits.ue(0);
        }
        bits.u(1, u32::from(self.prediction.has_temporal_motion));
        // no additional information and no extension
        bits.u(1, u32::from(self.samples.smooths_strongly)).u(1, 0).u(1, 0);
        unit(0x42, &mut bits)
    }

    fn write_stored_references(&self, bits: &mut BitWriter) {
        let counts = self.prediction.references.counts();
        bits.ue(counts.len() as u32);
        for (index, &count) in counts.iter().enumerate() {
            let entry = |distance: i32| Entry {
                distance: -distance,
                is_used: true,
            };
            let set = ReferenceSet {
                before: (1..=count).map(entry).collect(),
                ..ReferenceSet::default()
            };
            set.write(bits, index > 0);
        }
    }

    fn write_tiles(&self, bits: &mut BitWriter) {
        let (Some(tiles), Some(columns)) = (self.tiles, self.tile_columns()) else {
            return;
        };
        bits.ue(columns - 1).ue(0);
        match tiles {
            Tiles::Even(_) => {
                bits.u(1, 1);
            }
            Tiles::Wide(width) => {
                bits.u(1, 0);
                for _ in 1..columns {
                    bits.ue((width >> self.blocks.tree) - 1);
                }
            }
        }
        // the filter goes over their edges
        bits.u(1, 1);
    }

    fn picture_set(&self) -> Vec<u8> {
        let (blocks, header, prediction, samples) = (&self.blocks, &self.header, &self.prediction, &self.samples);
        let mut bits = BitWriter::default();
        // no dependent segments, all pictures shown, no additional bits
        bits.ue(0).ue(0).u(1, 0).u(1, 0).u(3, 0);
        bits.u(1, u32::from(blocks.hides_signs))
            .u(1, u32::from(prediction.has_context_choice))
            .ue(prediction.active[0] - 1)
            .ue(prediction.active[1] - 1)
            .se(self.initial_qp - USUAL_QP)
            .u(1, u32::from(samples.constrains_intra))
            .u(1, u32::from(blocks.skips_transforms))
            .u(1, u32::from(blocks.qp_depth.is_some()));
        if let Some(depth) = blocks.qp_depth {
            bits.ue(depth);
        }
        bits.se(samples.chroma_offsets[0])
            .se(samples.chroma_offsets[1])
            .u(1, u32::from(header.has_chroma_offsets))
            .u(1, u32::from(prediction.weights[0]))
            .u(1, u32::from(prediction.weights[1]));
        // no blocks without loss; a single tile is none
        let has_tiles = self.tile_columns().is_some_and(|columns| columns > 1);
        bits.u(1, 0)
            .u(1, u32::from(has_tiles))
            .u(1, u32::from(self.has_wavefronts()));
        if has_tiles {
            self.write_tiles(&mut bits);
        }
        bits.u(1, u32::from(header.filters_across));
        let is_unusual = samples.leaves_edges || samples.filter_offsets != [0; 2];
        bits.u(1, u32::from(header.overrides_deblocking || is_unusual));
        if header.overrides_deblocking || is_unusual {
            bits.u(1, u32::from(header.overrides_deblocking))
                .u(1, u32::from(samples.leaves_edges));
            if !samples.leaves_edges {
                bits.se(samples.filter_offsets[0]).se(samples.filter_offsets[1]);
            }
        }
        // no own matrices and no extensions
        bits.u(1, 0)
            .u(1, u32::from(prediction.modifies_lists))
            .ue(samples.log2_parallel_merge - 2)
            .u(1, 0)
            .u(1, 0);
        unit(0x44, &mut bits)
    }

    pub(super) fn sets(&self) -> [Vec<u8>; 3] {
        [self.video_set(), self.sequence_set(), self.picture_set()]
    }
}

fn unit(header: u8, bits: &mut BitWriter) -> Vec<u8> {
    let mut unit = vec![header, 1];
    escape(&bits.finish(), &mut unit);
    unit
}

#[cfg(test)]
mod tests;
