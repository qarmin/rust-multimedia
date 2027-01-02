//! What has to be found out about a stream that lost its parameter sets, and the sets that say it.

use crate::decoders::common::{
    bit_writer::{BitWriter, escape},
    guessing::COMMON_SIZES,
};

pub(super) const MACROBLOCK: u32 = 16;
pub(super) const QP_BASE: i32 = 26;
/// Values of `chroma_format_idc`.
pub(super) const MONOCHROME: u32 = 0;
pub(super) const YUV_420: u32 = 1;
pub(super) const YUV_422: u32 = 2;
pub(super) const YUV_444: u32 = 3;
const MIN_LOG2_BITS: u32 = 4;
pub(super) const MAX_REFERENCE_FRAMES: u32 = 16;

/// How the place of a picture in the order of showing is coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Order {
    /// Its lowest bits, this many.
    Coded(u32),
    /// Difference to what is expected.
    Expected,
    /// That of decoding.
    Decoding,
}

/// Which references of a predicted slice have weights in its header: that depends on the lengths of the lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Weights {
    pub(super) predicted: bool,
    pub(super) bidirectional: bool,
}

/// Everything that the headers of slices depend on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct HeaderFields {
    pub(super) frame_num_bits: u32,
    pub(super) frames_only: bool,
    pub(super) order: Order,
    pub(super) has_bottom_order: bool,
    pub(super) uses_cabac: bool,
    pub(super) weights: Weights,
    pub(super) references: [u32; 2],
    pub(super) controls_filter: bool,
}

/// How samples are coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Format {
    pub(super) chroma: u32,
    pub(super) depth: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Settings {
    pub(super) header: HeaderFields,
    pub(super) format: Format,
    /// In macroblocks.
    pub(super) columns: u32,
    pub(super) rows: u32,
    pub(super) adaptive_fields: bool,
    pub(super) transform_8x8: bool,
    /// Coefficients are scaled by the matrices of the standard.
    pub(super) has_matrices: bool,
    pub(super) direct_8x8: bool,
    pub(super) constrained_intra: bool,
    pub(super) implicit_weights: bool,
    pub(super) quantiser: i32,
    pub(super) chroma_offset: i32,
    pub(super) reference_frames: u32,
    pub(super) reordered_frames: u32,
    pub(super) allows_gaps: bool,
    /// Columns on the right and rows at the bottom that are not shown. Those of a common size, unless they are known.
    pub(super) padding: Option<[u32; 2]>,
}

impl Settings {
    /// Size of the shown picture: without the padding, the common one that needs these macroblocks, or all of them.
    pub(super) fn shown_size(&self) -> (u32, u32) {
        let coded = (self.columns * MACROBLOCK, self.rows * MACROBLOCK);
        if let Some([right, bottom]) = self.padding {
            return (coded.0 - right, coded.1 - bottom);
        }
        let unit = MACROBLOCK * self.unit_rows();
        let needed = |(width, height): (u32, u32)| (width.next_multiple_of(MACROBLOCK), height.next_multiple_of(unit));
        let turned = COMMON_SIZES.iter().map(|&(width, height)| (height, width));
        let mut sizes = COMMON_SIZES.iter().copied().chain(turned);
        sizes.find(|&size| needed(size) == coded).unwrap_or(coded)
    }

    /// Leaves out the lines that were seen to be padding, unless the size is a common one: then they are only taken for it.
    pub(super) fn with_padding(&self, seen: [Option<u32>; 2]) -> Self {
        let whole = [self.columns, self.rows].map(|count| count * MACROBLOCK);
        let (width, height) = Self { padding: None, ..*self }.shown_size();
        let is_common = COMMON_SIZES
            .iter()
            .any(|&size| size == (width, height) || size == (height, width));
        let padding = if is_common {
            [whole[0] - width, whole[1] - height]
        } else {
            seen.map(Option::unwrap_or_default)
        };
        Self {
            padding: Some(padding),
            ..*self
        }
    }

    /// Rows of macroblocks that the height is counted in.
    pub(super) const fn unit_rows(&self) -> u32 {
        if self.header.frames_only { 1 } else { 2 }
    }

    pub(super) const fn with_size(&self, columns: u32, rows: u32) -> Self {
        Self { columns, rows, ..*self }
    }

    /// The sequence parameter set and picture parameter sets with these numbers, which are all the same.
    pub(super) fn sets(&self, numbers: &[u32]) -> Vec<Vec<u8>> {
        let pictures = numbers.iter().map(|&number| self.picture_set(number));
        std::iter::once(self.sequence_set()).chain(pictures).collect()
    }

    const fn is_high(&self) -> bool {
        self.transform_8x8 || self.has_matrices || self.format.chroma != YUV_420 || self.format.depth > 8
    }

    const fn profile(&self) -> u32 {
        const MAIN: u32 = 77;
        const HIGH: u32 = 100;
        const HIGH_10: u32 = 110;
        const HIGH_422: u32 = 122;
        const HIGH_444: u32 = 244;
        match (self.format.chroma, self.format.depth) {
            (YUV_444, _) => HIGH_444,
            (YUV_422, _) => HIGH_422,
            (_, 9..) => HIGH_10,
            _ if self.is_high() => HIGH,
            _ => MAIN,
        }
    }

    fn sequence_set(&self) -> Vec<u8> {
        /// The buffer sizes in the set say more than the level.
        const LEVEL: u32 = 51;
        const LONGEST_VECTOR_LOG2: u32 = 15;
        let header = &self.header;
        let mut bits = BitWriter::default();
        bits.u(8, self.profile()).u(8, 0).u(8, LEVEL).ue(0);
        if self.is_high() {
            bits.ue(self.format.chroma);
            if self.format.chroma == YUV_444 {
                // no separate planes
                bits.u(1, 0);
            }
            // no lossless blocks
            bits.ue(self.format.depth - 8).ue(self.format.depth - 8).u(1, 0);
            bits.u(1, self.has_matrices.into());
            if self.has_matrices {
                // lists that are left out are those of the standard
                bits.u(if self.format.chroma == YUV_444 { 12 } else { 8 }, 0);
            }
        }
        bits.ue(header.frame_num_bits - MIN_LOG2_BITS);
        match header.order {
            Order::Coded(count) => bits.ue(0).ue(count - MIN_LOG2_BITS),
            // every reference picture is a frame later than the one before
            Order::Expected => bits.ue(1).u(1, 0).se(0).se(0).ue(1).se(2),
            Order::Decoding => bits.ue(2),
        };
        bits.ue(self.reference_frames).u(1, self.allows_gaps.into());
        bits.ue(self.columns - 1).ue(self.rows / self.unit_rows() - 1);
        bits.u(1, header.frames_only.into());
        if !header.frames_only {
            bits.u(1, self.adaptive_fields.into());
        }
        bits.u(1, self.direct_8x8.into());
        let (width, height) = self.shown_size();
        let crop_x = (self.columns * MACROBLOCK - width) / if self.format.chroma == YUV_444 { 1 } else { 2 };
        let crop_y =
            (self.rows * MACROBLOCK - height) / (if self.format.chroma == YUV_420 { 2 } else { 1 } * self.unit_rows());
        bits.u(1, (crop_x + crop_y > 0).into());
        if crop_x + crop_y > 0 {
            bits.ue(0).ue(crop_x).ue(0).ue(crop_y);
        }
        // only the limits of the buffers are known of the additional information
        bits.u(1, 1).u(8, 0).u(2, 0b11).ue(0).ue(0);
        bits.ue(LONGEST_VECTOR_LOG2).ue(LONGEST_VECTOR_LOG2);
        bits.ue(self.reordered_frames)
            .ue(self.reference_frames.max(self.reordered_frames));
        finished(0x67, &mut bits)
    }

    fn picture_set(&self, number: u32) -> Vec<u8> {
        const EXPLICIT_WEIGHTS: u32 = 1;
        const IMPLICIT_WEIGHTS: u32 = 2;
        let header = &self.header;
        let mut bits = BitWriter::default();
        bits.ue(number).ue(0);
        bits.u(1, header.uses_cabac.into()).u(1, header.has_bottom_order.into());
        // a single group of slices
        bits.ue(0);
        bits.ue(header.references[0] - 1).ue(header.references[1] - 1);
        bits.u(1, header.weights.predicted.into());
        let bidirectional = match (header.weights.bidirectional, self.implicit_weights) {
            (true, _) => EXPLICIT_WEIGHTS,
            (_, true) => IMPLICIT_WEIGHTS,
            _ => 0,
        };
        bits.u(2, bidirectional);
        bits.se(self.quantiser - QP_BASE).se(0).se(self.chroma_offset);
        // no redundant pictures
        bits.u(1, header.controls_filter.into())
            .u(1, self.constrained_intra.into())
            .u(1, 0);
        if self.is_high() {
            bits.u(1, self.transform_8x8.into()).u(1, 0).se(self.chroma_offset);
        }
        finished(0x68, &mut bits)
    }
}

fn finished(header: u8, bits: &mut BitWriter) -> Vec<u8> {
    let mut unit = vec![header];
    escape(&bits.finish(), &mut unit);
    unit
}
