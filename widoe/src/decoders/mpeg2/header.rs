//! Headers of ISO/IEC 13818-2, section 6.2, and of ISO/IEC 11172-2, which have the same start.

use super::tables::{DEFAULT_INTRA_MATRIX, NONLINEAR_SCALES};
use crate::decoders::common::{
    blocks::{bits::BitReader, picture::Lines, scan::ZIGZAG},
    media::{Chroma, ColorInfo, PixelAspect},
};

const FLAT_MATRIX: [u8; 64] = [16; 64];
/// Shared by the codes that say what an extension holds.
const EXTENSION_KIND_BITS: u32 = 4;

/// Why a header is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refusal {
    Malformed(&'static str),
    Unsupported(&'static str),
}

pub(super) type Parsed<T> = Result<T, Refusal>;

const fn malformed<T>(what: &'static str) -> Parsed<T> {
    Err(Refusal::Malformed(what))
}

const fn unsupported<T>(what: &'static str) -> Parsed<T> {
    Err(Refusal::Unsupported(what))
}

/// Settings of a sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Sequence {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) is_mpeg1: bool,
    /// There are no fields anywhere.
    pub(super) is_progressive: bool,
    pub(super) chroma: Chroma,
    pub(super) color: ColorInfo,
    aspect_code: u32,
    /// Weights of intra and other blocks of luma, then the same for chroma.
    pub(super) matrices: [[u8; 64]; 4],
}

fn read_matrix(bits: &mut BitReader<'_>) -> Parsed<[u8; 64]> {
    let mut matrix = [0; 64];
    for place in ZIGZAG {
        let weight = bits.read(8) as u8;
        if weight == 0 {
            return malformed("quantization matrix");
        }
        matrix[usize::from(place)] = weight;
    }
    Ok(matrix)
}

impl Sequence {
    pub(super) fn parse(bits: &mut BitReader<'_>) -> Parsed<Self> {
        let width = bits.read(12);
        let height = bits.read(12);
        let aspect_code = bits.read(4);
        // frame rate, bit rate, marker, size of the buffer and whether everything is constrained
        bits.skip(4 + 18 + 1 + 10 + 1);
        let intra = if bits.flag() {
            read_matrix(bits)?
        } else {
            DEFAULT_INTRA_MATRIX
        };
        let inter = if bits.flag() { read_matrix(bits)? } else { FLAT_MATRIX };
        if width == 0 || height == 0 || bits.is_overread() {
            return malformed("sequence header");
        }
        Ok(Self {
            width,
            height,
            is_mpeg1: true,
            is_progressive: true,
            chroma: Chroma::Yuv420,
            color: ColorInfo::default(),
            aspect_code,
            matrices: [intra, inter, intra, inter],
        })
    }

    /// MPEG-1 names shapes of samples, MPEG-2 those of the picture. By the standard the latter is about the size in the
    /// display extension, but what streams have there often makes no sense with it.
    pub(super) fn pixel_aspect(&self) -> Option<PixelAspect> {
        /// Heights of samples whose width is [`WIDTH`], from the second code on.
        const HEIGHTS: [u32; 13] = [
            6735, 7031, 7615, 8055, 8437, 8935, 9157, 9815, 10255, 10695, 10950, 11575, 12015,
        ];
        const WIDTH: u32 = 10_000;
        const SQUARE: u32 = 1;
        if self.aspect_code == SQUARE {
            return Some(PixelAspect::SQUARE);
        }
        if self.is_mpeg1 {
            let height = HEIGHTS.get((self.aspect_code as usize).checked_sub(2)?)?;
            return PixelAspect::new(WIDTH, *height);
        }
        let shape = match self.aspect_code {
            2 => (4, 3),
            3 => (16, 9),
            4 => (221, 100),
            _ => return None,
        };
        PixelAspect::of_display(shape, (self.width, self.height))
    }

    pub(super) const fn columns(&self) -> usize {
        self.width.div_ceil(16) as usize
    }

    /// Whether pictures have samples at the same places.
    pub(super) fn has_same_layout(&self, other: &Self) -> bool {
        let layout = |sequence: &Self| (sequence.columns(), sequence.rows(), sequence.chroma);
        layout(self) == layout(other)
    }

    /// Rows of macroblocks of a frame.
    pub(super) const fn rows(&self) -> usize {
        if self.is_progressive {
            self.height.div_ceil(16) as usize
        } else {
            2 * self.height.div_ceil(32) as usize
        }
    }

    /// Size of the chroma part of a macroblock.
    pub(super) const fn chroma_size(&self) -> (usize, usize) {
        match self.chroma {
            Chroma::Yuv444 => (16, 16),
            Chroma::Yuv422 => (8, 16),
            _ => (8, 8),
        }
    }

    fn extend(&mut self, bits: &mut BitReader<'_>) -> Parsed<()> {
        bits.skip(8);
        self.is_mpeg1 = false;
        self.is_progressive = bits.flag();
        self.chroma = match bits.read(2) {
            1 => Chroma::Yuv420,
            2 => Chroma::Yuv422,
            3 => Chroma::Yuv444,
            _ => return malformed("chroma format"),
        };
        self.width |= bits.read(2) << 12;
        self.height |= bits.read(2) << 12;
        Ok(())
    }

    fn read_display(&mut self, bits: &mut BitReader<'_>) {
        bits.skip(3);
        if bits.flag() {
            let codes = std::array::from_fn(|_| bits.read(8) as u8);
            self.color = ColorInfo::from_h273(false, codes);
        }
    }

    fn read_matrices(&mut self, bits: &mut BitReader<'_>) -> Parsed<()> {
        for index in 0..4 {
            if bits.flag() {
                let matrix = read_matrix(bits)?;
                self.matrices[index] = matrix;
                if index < 2 {
                    self.matrices[index + 2] = matrix;
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Intra,
    Predicted,
    Bidirectional,
}

impl Kind {
    /// From the first two bytes behind the start code of a picture.
    pub(super) fn of(body: &[u8]) -> Option<Self> {
        match body.get(1)? >> 3 & 7 {
            1 => Some(Self::Intra),
            2 => Some(Self::Predicted),
            3 => Some(Self::Bidirectional),
            _ => None,
        }
    }
}

/// Header of a picture, which may be a frame or one field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Picture {
    pub(super) kind: Kind,
    /// Codes of the range of vectors, for each direction the horizontal and the vertical one.
    pub(super) ranges: [[u32; 2]; 2],
    /// Vectors count whole samples.
    pub(super) in_whole_samples: [bool; 2],
    pub(super) dc_shift: u32,
    pub(super) lines: Lines,
    pub(super) top_field_first: bool,
    /// Neither vectors nor transforms of single fields.
    pub(super) only_frames: bool,
    pub(super) has_concealment_vectors: bool,
    pub(super) nonlinear_scale: bool,
    pub(super) other_intra_codes: bool,
    pub(super) alternate_scan: bool,
}

impl Picture {
    /// `is_mpeg2` when an extension of the sequence said so.
    pub(super) fn parse(bits: &mut BitReader<'_>, is_mpeg2: bool) -> Parsed<Self> {
        const DC_PICTURE: u32 = 4;
        bits.skip(10);
        let kind = match bits.read(3) {
            1 => Kind::Intra,
            2 => Kind::Predicted,
            3 => Kind::Bidirectional,
            // only MPEG-1 has them
            DC_PICTURE if !is_mpeg2 => return unsupported("pictures of DC coefficients"),
            _ => return malformed("type of a picture"),
        };
        bits.skip(16);
        let mut ranges = [[1; 2]; 2];
        let mut in_whole_samples = [false; 2];
        let directions = match kind {
            Kind::Intra => 0,
            Kind::Predicted => 1,
            Kind::Bidirectional => 2,
        };
        for (ranges, is_whole) in ranges.iter_mut().zip(&mut in_whole_samples).take(directions) {
            *is_whole = bits.flag();
            *ranges = [bits.read(3); 2];
        }
        if bits.is_overread() {
            return malformed("picture header");
        }
        Ok(Self {
            kind,
            ranges,
            in_whole_samples,
            dc_shift: 3,
            lines: Lines::Frame,
            top_field_first: true,
            only_frames: true,
            has_concealment_vectors: false,
            nonlinear_scale: false,
            other_intra_codes: false,
            alternate_scan: false,
        })
    }

    fn extend(&mut self, bits: &mut BitReader<'_>) -> Parsed<()> {
        for range in self.ranges.as_flattened_mut() {
            *range = bits.read(4);
        }
        self.in_whole_samples = [false; 2];
        self.dc_shift = 3 - bits.read(2);
        self.lines = match bits.read(2) {
            1 => Lines::Top,
            2 => Lines::Bottom,
            3 => Lines::Frame,
            _ => return malformed("structure of a picture"),
        };
        self.top_field_first = bits.flag();
        self.only_frames = bits.flag();
        self.has_concealment_vectors = bits.flag();
        self.nonlinear_scale = bits.flag();
        self.other_intra_codes = bits.flag();
        self.alternate_scan = bits.flag();
        if bits.is_overread() {
            return malformed("picture coding extension");
        }
        Ok(())
    }

    /// The ranges are checked when they are known for good, behind the extensions.
    pub(super) fn check_ranges(&self) -> Parsed<()> {
        const LARGEST: u32 = 9;
        let used = match self.kind {
            Kind::Intra if self.has_concealment_vectors => 1,
            Kind::Intra => 0,
            Kind::Predicted => 1,
            Kind::Bidirectional => 2,
        };
        if self
            .ranges
            .iter()
            .take(used)
            .flatten()
            .all(|range| (1..=LARGEST).contains(range))
        {
            Ok(())
        } else {
            malformed("range of motion vectors")
        }
    }

    /// Step of the quantizer, zero for a forbidden code.
    pub(super) fn scale(&self, code: u32) -> i32 {
        if self.nonlinear_scale {
            i32::from(NONLINEAR_SCALES[code as usize])
        } else {
            2 * code as i32
        }
    }
}

/// Reads an extension into what it extends.
pub(super) fn read_extension(
    bits: &mut BitReader<'_>,
    sequence: &mut Sequence,
    picture: Option<&mut Picture>,
) -> Parsed<()> {
    const SEQUENCE: u32 = 1;
    const DISPLAY: u32 = 2;
    const MATRICES: u32 = 3;
    const SCALABILITY: u32 = 5;
    const PICTURE_CODING: u32 = 8;
    match (bits.read(EXTENSION_KIND_BITS), picture) {
        (SEQUENCE, None) => sequence.extend(bits),
        (DISPLAY, None) => {
            sequence.read_display(bits);
            Ok(())
        }
        (MATRICES, Some(_)) => sequence.read_matrices(bits),
        (SCALABILITY, _) => unsupported("scalability"),
        (PICTURE_CODING, Some(picture)) => picture.extend(bits),
        (SEQUENCE | DISPLAY | MATRICES | PICTURE_CODING, _) => malformed("extension in the wrong place"),
        _ => Ok(()),
    }
}
