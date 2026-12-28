//! Headers of ISO/IEC 14496-2, section 6.2.

use super::tables::{DEFAULT_INTER_MATRIX, DEFAULT_INTRA_MATRIX};
use crate::decoders::common::{
    blocks::{
        bits::{BitReader, CodeTable},
        scan::ZIGZAG,
    },
    media::PixelAspect,
};

/// Bits that every resynchronization marker starts with.
const RECTANGULAR: u32 = 0;
const EXTENDED_ASPECT_RATIO: u32 = 15;
const MAX_WARPING_POINTS: u32 = 3;
const DEFAULT_QUANTIZER_BITS: u32 = 5;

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

fn marker(bits: &mut BitReader<'_>) -> Parsed<()> {
    if bits.flag() { Ok(()) } else { malformed("marker bit") }
}

/// Settings of a video object layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Layer {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) pixel_aspect: Option<PixelAspect>,
    /// Ticks in a second.
    pub(super) time_resolution: u32,
    /// Bits of a time below one second.
    pub(super) time_bits: u32,
    /// Ticks from each picture to the next, when they are said to be the same everywhere.
    pub(super) fixed_increment: Option<u32>,
    /// `None` when the stream does not say.
    pub(super) low_delay: Option<bool>,
    pub(super) interlaced: bool,
    /// Global motion compensation with this many points, and the bits of its precision.
    pub(super) sprite: Option<Sprite>,
    pub(super) quantizer_bits: u32,
    /// Weights of intra and other blocks for the second method of quantization.
    pub(super) matrices: Option<[[u8; 64]; 2]>,
    pub(super) quarter_sample: bool,
    pub(super) has_resync_markers: bool,
    /// Vectors, DC coefficients and other coefficients of a video packet follow each other.
    pub(super) is_partitioned: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Sprite {
    pub(super) points: u32,
    /// Vectors have a precision of `1 / 2^(accuracy + 1)`.
    pub(super) accuracy: u32,
}

fn read_matrix(bits: &mut BitReader<'_>, default: &[u8; 64]) -> Parsed<[u8; 64]> {
    if !bits.flag() {
        return Ok(*default);
    }
    let mut matrix = [0; 64];
    let mut last = 0;
    for (index, &place) in ZIGZAG.iter().enumerate() {
        let weight = bits.read(8) as u8;
        if weight == 0 {
            // the rest repeats the last weight
            if index == 0 {
                return malformed("quantization matrix");
            }
            ZIGZAG[index..]
                .iter()
                .for_each(|&place| matrix[usize::from(place)] = last);
            break;
        }
        last = weight;
        matrix[usize::from(place)] = weight;
    }
    Ok(matrix)
}

impl Layer {
    pub(super) fn parse(bits: &mut BitReader<'_>, object_version: u32) -> Parsed<Self> {
        // random access, type of the object
        bits.skip(9);
        let mut version = object_version;
        if bits.flag() {
            version = bits.read(4);
            bits.skip(3);
        }
        let pixel_aspect = match bits.read(4) {
            EXTENDED_ASPECT_RATIO => {
                let width = bits.read(8);
                PixelAspect::new(width, bits.read(8))
            }
            code => PixelAspect::from_h273(code as u8),
        };
        let mut low_delay = None;
        if bits.flag() {
            if bits.read(2) != 1 {
                return unsupported("chroma format");
            }
            low_delay = Some(bits.flag());
            if bits.flag() {
                // bit rate, size and fill of the buffer, with markers in between
                bits.skip(79);
            }
        }
        if bits.read(2) != RECTANGULAR {
            return unsupported("shapes");
        }
        marker(bits)?;
        let time_resolution = bits.read(16);
        if time_resolution == 0 {
            return malformed("time resolution");
        }
        marker(bits)?;
        let fixed_increment = bits.flag().then(|| bits.read(time_bits(time_resolution)));
        marker(bits)?;
        let width = bits.read(13);
        marker(bits)?;
        let height = bits.read(13);
        marker(bits)?;
        if width == 0 || height == 0 {
            return malformed("picture size");
        }
        let interlaced = bits.flag();
        if !bits.flag() {
            return unsupported("overlapped motion compensation");
        }
        let sprite = match bits.read(if version == 1 { 1 } else { 2 }) {
            0 => None,
            2 => {
                let points = bits.read(6);
                let accuracy = bits.read(2);
                if bits.flag() {
                    return unsupported("change of brightness");
                }
                if points > MAX_WARPING_POINTS {
                    return unsupported("sprites with more than three points");
                }
                Some(Sprite { points, accuracy })
            }
            1 => return unsupported("static sprites"),
            _ => return malformed("kind of sprite"),
        };
        let mut quantizer_bits = DEFAULT_QUANTIZER_BITS;
        if bits.flag() {
            quantizer_bits = bits.read(4);
            if bits.read(4) != 8 {
                return unsupported("more or less than 8 bits for a sample");
            }
            if !(3..=9).contains(&quantizer_bits) {
                return malformed("precision of the quantizer");
            }
        }
        let matrices = if bits.flag() {
            let intra = read_matrix(bits, &DEFAULT_INTRA_MATRIX)?;
            Some([intra, read_matrix(bits, &DEFAULT_INTER_MATRIX)?])
        } else {
            None
        };
        let quarter_sample = version != 1 && bits.flag();
        if !bits.flag() {
            return unsupported("estimation of complexity");
        }
        let has_resync_markers = !bits.flag();
        let is_partitioned = bits.flag();
        if is_partitioned && bits.flag() {
            return unsupported("reversible codes");
        }
        if is_partitioned && interlaced {
            return unsupported("interlaced video with data partitioning");
        }
        if version != 1 {
            if bits.flag() {
                return unsupported("NEWPRED");
            }
            if bits.flag() {
                return unsupported("reduced resolution");
            }
        }
        if bits.flag() {
            return unsupported("scalability");
        }
        if bits.is_overread() {
            return malformed("video object layer");
        }
        Ok(Self {
            width,
            height,
            pixel_aspect,
            time_resolution,
            time_bits: time_bits(time_resolution),
            fixed_increment: fixed_increment.filter(|&ticks| ticks > 0),
            low_delay,
            interlaced,
            sprite,
            quantizer_bits,
            matrices,
            quarter_sample,
            has_resync_markers,
            is_partitioned,
        })
    }

    /// The times of pictures are longer than their resolution allows, because the header belongs to another stream.
    const fn has_foreign_times(&self) -> bool {
        self.time_bits != time_bits(self.time_resolution)
    }

    pub(super) const fn columns(&self) -> usize {
        self.width.div_ceil(16) as usize
    }

    pub(super) const fn rows(&self) -> usize {
        self.height.div_ceil(16) as usize
    }
}

const fn time_bits(resolution: u32) -> u32 {
    let bits = (resolution - 1).bit_width();
    if bits == 0 { 1 } else { bits }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VopKind {
    Intra,
    Predicted,
    Bidirectional,
    /// Predicted, with global motion.
    Sprite,
}

impl VopKind {
    /// From the first byte behind the start code of a picture.
    pub(super) const fn of(byte: u8) -> Self {
        Self::new((byte >> 6) as u32)
    }

    const fn new(code: u32) -> Self {
        match code {
            0 => Self::Intra,
            1 => Self::Predicted,
            2 => Self::Bidirectional,
            _ => Self::Sprite,
        }
    }
}

/// Header of one picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Vop {
    pub(super) kind: VopKind,
    /// Whole seconds since the time the header refers to.
    pub(super) seconds: u32,
    pub(super) ticks: u32,
    pub(super) is_coded: bool,
    pub(super) round_down: bool,
    /// From this quantizer on, DC coefficients are coded like the others.
    pub(super) dc_threshold: u32,
    pub(super) top_field_first: bool,
    pub(super) alternate_scan: bool,
    pub(super) warping: [[i32; 2]; 3],
    pub(super) quantizer: u32,
    pub(super) forward_range: u32,
    pub(super) backward_range: u32,
}

const fn dc_threshold(code: u32) -> u32 {
    match code {
        0 => u32::MAX,
        7 => 0,
        code => 11 + 2 * code,
    }
}

/// Table B-33: bits of a component of a warping point.
fn warping_sizes() -> CodeTable<u8> {
    let short = [
        (0b00_u16, 2, 0),
        (0b010, 3, 1),
        (0b011, 3, 2),
        (0b100, 3, 3),
        (0b101, 3, 4),
        (0b110, 3, 5),
    ];
    let long = (6..=14).map(|size| {
        let length = size - 2;
        ((1 << length) - 2, length, size)
    });
    CodeTable::new(short.into_iter().chain(long))
}

fn read_warping(bits: &mut BitReader<'_>, points: u32) -> Parsed<[[i32; 2]; 3]> {
    let sizes = warping_sizes();
    let mut warping = [[0; 2]; 3];
    for value in warping.iter_mut().take(points as usize).flatten() {
        let Some(size) = sizes.read(bits) else {
            return malformed("warping point");
        };
        *value = signed(bits, u32::from(size));
        marker(bits)?;
    }
    Ok(warping)
}

/// A number whose first bit is zero when it is negative, as differences of DC coefficients are coded as well.
pub(super) fn signed(bits: &mut BitReader<'_>, size: u32) -> i32 {
    if size == 0 {
        return 0;
    }
    let value = bits.read(size) as i32;
    if value >> (size - 1) == 0 {
        value - (1 << size) + 1
    } else {
        value
    }
}

fn read_time(bits: &mut BitReader<'_>, layer: &Layer) -> Parsed<(u32, u32)> {
    let mut seconds = 0;
    while bits.flag() {
        seconds += 1;
        if bits.is_overread() {
            return malformed("time of a picture");
        }
    }
    marker(bits)?;
    let ticks = bits.read(layer.time_bits);
    marker(bits)?;
    if ticks >= layer.time_resolution && !layer.has_foreign_times() {
        return malformed("time of a picture");
    }
    Ok((seconds, ticks))
}

fn read_range(bits: &mut BitReader<'_>) -> Parsed<u32> {
    match bits.read(3) {
        0 => malformed("range of motion vectors"),
        range => Ok(range),
    }
}

impl Vop {
    pub(super) fn parse(bits: &mut BitReader<'_>, layer: &Layer) -> Parsed<Self> {
        let kind = VopKind::new(bits.read(2));
        let (seconds, ticks) = read_time(bits, layer)?;
        let mut vop = Self {
            kind,
            seconds,
            ticks,
            is_coded: bits.flag(),
            round_down: false,
            dc_threshold: u32::MAX,
            top_field_first: true,
            alternate_scan: false,
            warping: [[0; 2]; 3],
            quantizer: 0,
            forward_range: 1,
            backward_range: 1,
        };
        if !vop.is_coded {
            return Ok(vop);
        }
        if matches!(kind, VopKind::Predicted | VopKind::Sprite) {
            vop.round_down = bits.flag();
        }
        vop.dc_threshold = dc_threshold(bits.read(3));
        if layer.interlaced {
            vop.top_field_first = bits.flag();
            vop.alternate_scan = bits.flag();
        }
        if kind == VopKind::Sprite {
            let Some(sprite) = layer.sprite else {
                return malformed("picture with global motion in a layer without it");
            };
            vop.warping = read_warping(bits, sprite.points)?;
        }
        vop.quantizer = bits.read(layer.quantizer_bits);
        if vop.quantizer == 0 {
            return malformed("quantizer");
        }
        if kind != VopKind::Intra {
            vop.forward_range = read_range(bits)?;
        }
        if kind == VopKind::Bidirectional {
            vop.backward_range = read_range(bits)?;
        }
        if bits.is_overread() {
            return malformed("picture header");
        }
        Ok(vop)
    }

    /// Zeros in front of the one bit that ends a resynchronization marker.
    pub(super) fn marker_zeros(&self) -> u32 {
        match self.kind {
            VopKind::Intra => 16,
            VopKind::Predicted | VopKind::Sprite => 15 + self.forward_range,
            VopKind::Bidirectional => (15 + self.forward_range.max(self.backward_range)).max(17),
        }
    }

    /// Header of a video packet after its marker: the macroblock it starts with and the quantizer.
    pub(super) fn parse_packet(&self, bits: &mut BitReader<'_>, layer: &Layer) -> Parsed<(usize, u32)> {
        let macroblocks = layer.columns() * layer.rows();
        let index = bits.read((macroblocks - 1).checked_ilog2().map_or(1, |bits| bits + 1)) as usize;
        let quantizer = bits.read(layer.quantizer_bits);
        if index >= macroblocks || quantizer == 0 {
            return malformed("video packet header");
        }
        if bits.flag() {
            read_time(bits, layer)?;
            if VopKind::new(bits.read(2)) != self.kind {
                return malformed("video packet header");
            }
            bits.skip(3);
            if self.kind == VopKind::Sprite {
                read_warping(bits, layer.sprite.map_or(0, |sprite| sprite.points))?;
            }
            if self.kind != VopKind::Intra {
                read_range(bits)?;
            }
            if self.kind == VopKind::Bidirectional {
                read_range(bits)?;
            }
        }
        Ok((index, quantizer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_needs_as_many_bits_as_its_largest_value() {
        assert_eq!(
            [1, 2, 3, 24, 25, 32, 33, 30_000].map(time_bits),
            [1, 1, 2, 5, 5, 5, 6, 15]
        );
    }

    #[test]
    fn differences_have_the_sign_in_their_first_bit() {
        let mut bits = BitReader::new(&[0b0110_0010]);
        assert_eq!(
            [signed(&mut bits, 1), signed(&mut bits, 2), signed(&mut bits, 3)],
            [-1, 3, -7]
        );
    }
}
