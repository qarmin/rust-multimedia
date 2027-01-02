//! The uncompressed header, VP9 bitstream specification, sections 6.2 and 7.2.

use super::{block::Interpolation, segmentation::Segmentation};
use crate::decoders::common::{bit_reader::BitReader, bit_writer::BitWriter};

const FRAME_MARKER: u32 = 2;
const SYNC_CODE: u32 = 0x49_83_42;
const COLOR_SPACE_RGB: u8 = 7;
const COLOR_SPACE_BT601: u8 = 1;
const MIN_TILE_SUPERBLOCKS: usize = 4;
const MAX_TILE_SUPERBLOCKS: usize = 64;
const SUPERBLOCK_LOG2: usize = 6;
const COMPRESSED_SIZE_BITS: u32 = 16;
/// Interpolation filters in the order of their numbers in the header.
const INTERPOLATIONS: [Interpolation; 4] = [
    Interpolation::Smooth,
    Interpolation::Regular,
    Interpolation::Sharp,
    Interpolation::Bilinear,
];
const TRUNCATED: &str = "VP9 frame header";

/// How the samples are stored, which only key frames and frames of intra blocks can change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Format {
    pub(super) bit_depth: u8,
    /// Horizontal and vertical, 0 or 1.
    pub(super) subsampling: [usize; 2],
    pub(super) color_space: u8,
    pub(super) full_range: bool,
}

impl Default for Format {
    fn default() -> Self {
        Self {
            bit_depth: 8,
            subsampling: [1, 1],
            color_space: COLOR_SPACE_BT601,
            full_range: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Size {
    pub(super) width: usize,
    pub(super) height: usize,
}

impl Size {
    /// In 8x8 units.
    pub(super) const fn columns(self) -> usize {
        self.width.div_ceil(8)
    }

    /// In 8x8 units.
    pub(super) const fn rows(self) -> usize {
        self.height.div_ceil(8)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FrameKind {
    Key,
    /// Intra blocks only, other frames stay available.
    Intra,
    Inter,
}

/// Which stored probabilities a frame without dependence on earlier ones resets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ContextReset {
    Nothing,
    Current,
    All,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct LoopFilter {
    pub(super) level: u8,
    pub(super) sharpness: u8,
    pub(super) uses_deltas: bool,
    pub(super) reference_deltas: [i8; 4],
    pub(super) mode_deltas: [i8; 2],
}

impl Default for LoopFilter {
    fn default() -> Self {
        Self {
            level: 0,
            sharpness: 0,
            uses_deltas: true,
            reference_deltas: [1, 0, -1, -1],
            mode_deltas: [0, 0],
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Quantization {
    pub(super) base: u8,
    pub(super) luma_dc_delta: i32,
    pub(super) chroma_dc_delta: i32,
    pub(super) chroma_ac_delta: i32,
}

impl Quantization {
    pub(super) const fn is_lossless(&self) -> bool {
        self.base == 0 && self.luma_dc_delta == 0 && self.chroma_dc_delta == 0 && self.chroma_ac_delta == 0
    }
}

/// What later headers build on.
#[derive(Clone, Debug, Default)]
pub(super) struct Persistent {
    pub(super) format: Format,
    pub(super) filter: LoopFilter,
    pub(super) segmentation: Segmentation,
}

#[derive(Clone, Debug)]
pub(super) struct FrameHeader {
    pub(super) kind: FrameKind,
    pub(super) is_shown: bool,
    pub(super) is_resilient: bool,
    pub(super) reset: ContextReset,
    /// One bit for each stored frame that this one replaces.
    pub(super) refresh: u8,
    pub(super) references: [usize; 3],
    /// By `Reference`.
    pub(super) sign_bias: [bool; 4],
    pub(super) size: Size,
    pub(super) high_precision: bool,
    /// `None` when every block chooses its own.
    pub(super) interpolation: Option<Interpolation>,
    pub(super) saves_context: bool,
    pub(super) adapts_context: bool,
    pub(super) context: usize,
    pub(super) quantization: Quantization,
    pub(super) tile_columns_log2: usize,
    pub(super) tile_rows_log2: usize,
    /// Bytes of the compressed header.
    pub(super) compressed_size: usize,
    /// The byte and the bit in it from which on that number is written.
    pub(super) compressed_size_place: [usize; 2],
}

impl FrameHeader {
    pub(super) fn is_intra(&self) -> bool {
        self.kind != FrameKind::Inter
    }

    pub(super) fn is_independent(&self) -> bool {
        self.is_intra() || self.is_resilient
    }

    /// Number of the kept probabilities that the frame starts with and may replace.
    pub(super) fn used_context(&self) -> usize {
        if self.is_independent() { 0 } else { self.context }
    }
}

pub(super) enum Header {
    /// Shows a stored frame again.
    Existing(usize),
    Frame(Box<FrameHeader>),
}

fn flag_or(bits: &mut BitReader<'_>, is_read: bool, default: bool) -> bool {
    if is_read { bits.flag() } else { default }
}

/// Magnitude, then sign.
fn signed(bits: &mut BitReader<'_>, count: u32) -> i32 {
    let value = bits.read(count) as i32;
    if bits.flag() { -value } else { value }
}

fn delta(bits: &mut BitReader<'_>) -> i32 {
    if bits.flag() { signed(bits, 4) } else { 0 }
}

/// The start of a frame up to where the kinds differ.
struct Start {
    profile: u32,
    existing: Option<usize>,
    is_key: bool,
}

fn read_start(bits: &mut BitReader<'_>) -> Result<Start, &'static str> {
    if bits.read(2) != FRAME_MARKER {
        return Err("VP9 frame marker");
    }
    let profile = bits.read(1) | bits.read(1) << 1;
    if profile == 3 && bits.flag() {
        return Err("reserved VP9 profile");
    }
    let existing = bits.flag().then(|| bits.read(3) as usize);
    let is_key = existing.is_none() && !bits.flag();
    Ok(Start {
        profile,
        existing,
        is_key,
    })
}

pub fn starts_with_key_frame(data: &[u8]) -> bool {
    read_start(&mut BitReader::new(data)).is_ok_and(|start| start.is_key)
}

/// Size of a key frame at the start of a packet, `None` for any other frame.
pub fn picture_size(data: &[u8]) -> Option<(u32, u32)> {
    let bits = &mut BitReader::new(data);
    let start = read_start(bits).ok().filter(|start| start.is_key)?;
    let _is_shown = bits.flag();
    let _is_resilient = bits.flag();
    read_sync_code(bits).ok()?;
    read_format(bits, start.profile).ok()?;
    let size = read_size(bits);
    (!bits.is_overread()).then_some((size.width as u32, size.height as u32))
}

fn read_sync_code(bits: &mut BitReader<'_>) -> Result<(), &'static str> {
    if bits.read(24) == SYNC_CODE {
        Ok(())
    } else {
        Err("VP9 sync code")
    }
}

fn read_format(bits: &mut BitReader<'_>, profile: u32) -> Result<Format, &'static str> {
    let has_other_subsampling = profile & 1 == 1;
    let bit_depth = match profile {
        0 | 1 => 8,
        _ if bits.flag() => 12,
        _ => 10,
    };
    let color_space = bits.read(3) as u8;
    let (full_range, subsampling) = if color_space == COLOR_SPACE_RGB {
        if !has_other_subsampling {
            return Err("VP9 color space");
        }
        (true, [0, 0])
    } else {
        let full_range = bits.flag();
        let subsampling = if has_other_subsampling {
            [bits.read(1) as usize, bits.read(1) as usize]
        } else {
            [1, 1]
        };
        if has_other_subsampling && subsampling == [1, 1] {
            return Err("VP9 chroma subsampling");
        }
        (full_range, subsampling)
    };
    if has_other_subsampling && bits.flag() {
        return Err("reserved bit of the VP9 color format");
    }
    Ok(Format {
        bit_depth,
        subsampling,
        color_space,
        full_range,
    })
}

fn read_size(bits: &mut BitReader<'_>) -> Size {
    Size {
        width: bits.read(16) as usize + 1,
        height: bits.read(16) as usize + 1,
    }
}

/// The size for display is only a hint.
fn skip_render_size(bits: &mut BitReader<'_>) {
    if bits.flag() {
        bits.skip(32);
    }
}

fn read_interpolation(bits: &mut BitReader<'_>) -> Option<Interpolation> {
    (!bits.flag()).then(|| INTERPOLATIONS[bits.read(2) as usize])
}

impl LoopFilter {
    fn read(&mut self, bits: &mut BitReader<'_>) {
        self.level = bits.read(6) as u8;
        self.sharpness = bits.read(3) as u8;
        self.uses_deltas = bits.flag();
        if self.uses_deltas && bits.flag() {
            for delta in self.reference_deltas.iter_mut().chain(&mut self.mode_deltas) {
                if bits.flag() {
                    *delta = signed(bits, 6) as i8;
                }
            }
        }
    }
}

impl Quantization {
    fn read(bits: &mut BitReader<'_>) -> Self {
        Self {
            base: bits.read(8) as u8,
            luma_dc_delta: delta(bits),
            chroma_dc_delta: delta(bits),
            chroma_ac_delta: delta(bits),
        }
    }
}

fn read_tile_columns_log2(bits: &mut BitReader<'_>, columns: usize) -> usize {
    let superblocks = columns.div_ceil(8);
    let min = (0..SUPERBLOCK_LOG2)
        .find(|&log2| MAX_TILE_SUPERBLOCKS << log2 >= superblocks)
        .unwrap_or(SUPERBLOCK_LOG2);
    let max = (1..usize::BITS as usize)
        .find(|&log2| superblocks >> log2 < MIN_TILE_SUPERBLOCKS)
        .map_or(0, |log2| log2 - 1);
    let mut log2 = min;
    while log2 < max && bits.flag() {
        log2 += 1;
    }
    log2
}

/// Sizes of the stored frames, by their number.
pub(super) type StoredSizes = [Option<Size>; 8];

struct Dependence {
    references: [usize; 3],
    sign_bias: [bool; 4],
    size: Size,
    high_precision: bool,
    interpolation: Option<Interpolation>,
}

impl Dependence {
    fn none(size: Size) -> Self {
        Self {
            references: [0; 3],
            sign_bias: [false; 4],
            size,
            high_precision: false,
            interpolation: Some(Interpolation::Regular),
        }
    }

    fn read(bits: &mut BitReader<'_>, stored: &StoredSizes) -> Result<Self, &'static str> {
        let mut references = [0; 3];
        let mut sign_bias = [false; 4];
        for (reference, bias) in references.iter_mut().zip(&mut sign_bias[1..]) {
            *reference = bits.read(3) as usize;
            *bias = bits.flag();
        }
        let size = match references.iter().find(|_| bits.flag()) {
            Some(&reference) => stored[reference].ok_or(super::MISSING_REFERENCE)?,
            None => read_size(bits),
        };
        skip_render_size(bits);
        Ok(Self {
            references,
            sign_bias,
            size,
            high_precision: bits.flag(),
            interpolation: read_interpolation(bits),
        })
    }
}

impl Persistent {
    /// The header that shows a stored frame and nothing else.
    pub(super) fn show(&self, slot: usize) -> Vec<u8> {
        let Format {
            bit_depth, subsampling, ..
        } = self.format;
        let has_other_subsampling = subsampling != [1, 1];
        let mut bits = BitWriter::default();
        bits.u(2, FRAME_MARKER);
        bits.u(1, has_other_subsampling.into());
        bits.u(1, (bit_depth > 8).into());
        if has_other_subsampling && bit_depth > 8 {
            bits.u(1, 0);
        }
        bits.u(1, 1).u(3, slot as u32);
        bits.align(false).take()
    }

    /// Reads the header of a frame and changes what it passes on to later frames.
    pub(super) fn read_header(&mut self, data: &[u8], stored: &StoredSizes) -> Result<(Header, usize), &'static str> {
        let bits = &mut BitReader::new(data);
        let start = read_start(bits)?;
        if let Some(existing) = start.existing {
            return if bits.is_overread() || !bits.is_rest_zero() {
                Err("padding of a VP9 frame header")
            } else {
                Ok((Header::Existing(existing), data.len()))
            };
        }
        let is_shown = bits.flag();
        let is_resilient = bits.flag();
        let kind = match (start.is_key, flag_or(bits, !start.is_key && !is_shown, false)) {
            (true, _) => FrameKind::Key,
            (false, true) => FrameKind::Intra,
            (false, false) => FrameKind::Inter,
        };
        let reset = match if start.is_key || is_resilient { 0 } else { bits.read(2) } {
            _ if start.is_key || is_resilient => ContextReset::All,
            2 => ContextReset::Current,
            3 => ContextReset::All,
            _ => ContextReset::Nothing,
        };
        if kind != FrameKind::Inter {
            read_sync_code(bits)?;
            self.format = if start.is_key || start.profile > 0 {
                read_format(bits, start.profile)?
            } else {
                Format::default()
            };
        }
        let refresh = if start.is_key { u8::MAX } else { bits.read(8) as u8 };
        let dependence = if kind == FrameKind::Inter {
            Dependence::read(bits, stored)?
        } else {
            let size = read_size(bits);
            skip_render_size(bits);
            Dependence::none(size)
        };
        let saves_context = flag_or(bits, !is_resilient, false);
        let is_parallel = flag_or(bits, !is_resilient, true);
        let context = bits.read(2) as usize;
        if kind != FrameKind::Inter || is_resilient {
            self.filter = LoopFilter::default();
            self.segmentation = Segmentation::default();
        }
        self.filter.read(bits);
        let quantization = Quantization::read(bits);
        self.segmentation.read(bits);
        let tile_columns_log2 = read_tile_columns_log2(bits, dependence.size.columns());
        let tile_rows_log2 = if bits.flag() { 1 + bits.read(1) as usize } else { 0 };
        let compressed_size_place = [bits.position() / 8, bits.position() % 8];
        let compressed_size = bits.read(COMPRESSED_SIZE_BITS) as usize;
        if bits.is_overread() {
            return Err(TRUNCATED);
        }
        if compressed_size == 0 {
            return Err("size of the compressed VP9 header");
        }
        let end = bits.position().next_multiple_of(8);
        if bits.read((end - bits.position()) as u32) != 0 {
            return Err("padding of a VP9 frame header");
        }
        let Dependence {
            references,
            sign_bias,
            size,
            high_precision,
            interpolation,
        } = dependence;
        let header = FrameHeader {
            kind,
            is_shown,
            is_resilient,
            reset,
            refresh,
            references,
            sign_bias,
            size,
            high_precision,
            interpolation,
            saves_context,
            adapts_context: !is_parallel,
            context,
            quantization,
            tile_columns_log2,
            tile_rows_log2,
            compressed_size,
            compressed_size_place,
        };
        Ok((Header::Frame(Box::new(header)), end / 8))
    }
}
