//! The headers of the stream (sections 5.5 and 5.9 of the specification): 4:2:0 with one tile.

use super::{
    bits::{BitWriter, leb128},
    cdef_search::CdefChoice,
    lf::LfLevels,
};

const OBU_SEQUENCE_HEADER: u8 = 1;
const OBU_TEMPORAL_DELIMITER: u8 = 2;
const OBU_FRAME_HEADER: u8 = 3;
const OBU_FRAME: u8 = 6;
const SB_LOG2: u32 = 6;
const MAX_TILES: u32 = 64;
const MAX_TILE_WIDTH_SB: u32 = 4096 >> SB_LOG2;
const FRAME_TYPE_KEY: u64 = 0;
const FRAME_TYPE_INTER: u64 = 1;
const PRIMARY_REF_NONE: u64 = 7;
pub const REFS_PER_FRAME: usize = 7;
/// Frame ids, superblocks of 128 samples, filter intra, intra edge filter, interintra, masked compound, warped motion and dual filter.
const TOOLS_BEFORE_ORDER: usize = 8;
const ORDER_BITS: u32 = 7;
const LEVEL_4_0: u64 = 8;
const LEVEL_5_1: u64 = 13;
const LEVEL_6_3: u64 = 19;

#[derive(Clone, Copy)]
pub struct StreamParams {
    pub width: u32,
    pub height: u32,
    pub is_deep: bool,
    pub full_range: bool,
    pub color_codes: [u8; 3],
}

fn obu(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![(kind << 3) | 0x02];
    leb128(payload.len(), &mut out);
    out.extend_from_slice(payload);
    out
}

pub fn temporal_delimiter() -> Vec<u8> {
    obu(OBU_TEMPORAL_DELIMITER, &[])
}

const fn bits_for(value: u32) -> u32 {
    value.bit_width()
}

pub fn sequence_header(params: StreamParams) -> Vec<u8> {
    let mut bits = BitWriter::default();
    // profile, still picture, its reduced header, timing, display delay, operating points
    bits.put(0, 3);
    bits.put(0, 4);
    bits.put(0, 5);
    bits.put(0, 12);
    let area = u64::from(params.width) * u64::from(params.height);
    let level = if area <= 2_228_224 {
        LEVEL_4_0
    } else if area <= 8_912_896 {
        LEVEL_5_1
    } else {
        LEVEL_6_3
    };
    bits.put(level, 5);
    // the tier follows levels above 3.3, as all of these are
    bits.flag(false);
    let sides = [params.width, params.height].map(|side| (side - 1, bits_for(side - 1).max(1)));
    for (_, length) in sides {
        bits.put(u64::from(length - 1), 4);
    }
    for (side, length) in sides {
        bits.put(u64::from(side), length);
    }
    for _ in 0..TOOLS_BEFORE_ORDER {
        bits.flag(false);
    }
    // order hints, without weights by distance and without vectors of other pictures
    bits.flag(true);
    bits.put(0, 2);
    // each picture tells whether it uses the tools for screen content, but none has vectors of whole samples
    let (tools_by_picture, whole_vectors_by_picture, whole_vectors) = (true, false, false);
    bits.flag(tools_by_picture);
    bits.flag(whole_vectors_by_picture);
    bits.flag(whole_vectors);
    bits.put(u64::from(ORDER_BITS - 1), 3);
    let (superres, cdef, restoration) = (false, true, false);
    bits.flag(superres);
    bits.flag(cdef);
    bits.flag(restoration);
    // 10 bits, monochrome, colours
    bits.flag(params.is_deep);
    bits.flag(false);
    bits.flag(true);
    for code in params.color_codes {
        bits.put(u64::from(code), 8);
    }
    bits.flag(params.full_range);
    // position of chroma, separate steps for its planes, film grain
    bits.put(0, 2);
    bits.put(0, 2);
    bits.trailing_bits();
    obu(OBU_SEQUENCE_HEADER, &bits.bytes)
}

/// How many times the size must be doubled to reach the target.
fn tile_log2(size: u32, target: u32) -> u32 {
    (0..u32::BITS)
        .find(|&doublings| size << doublings >= target)
        .unwrap_or(0)
}

pub struct FrameHeader<'a> {
    pub stream: StreamParams,
    pub quantizer: u8,
    pub is_key: bool,
    /// Otherwise it is shown later.
    pub is_shown: bool,
    /// Number of the picture in the order of showing.
    pub order: u32,
    /// The slots that keep the picture, one bit each.
    pub refresh: u8,
    /// The slots of the references.
    pub slots: [u8; REFS_PER_FRAME],
    /// Numbers of the pictures in those slots.
    pub orders: [u32; REFS_PER_FRAME],
    /// The reference whose probabilities the picture starts with, from 0 on.
    pub primary: u8,
    pub has_compound: bool,
    pub has_palettes: bool,
    pub deblocking: &'a LfLevels,
    pub cdef: &'a CdefChoice,
}

impl FrameHeader<'_> {
    /// Whether the specification asks if blocks may take two references without telling so (section 5.9.22).
    fn asks_for_skip_mode(&self) -> bool {
        let before = self.orders.iter().filter(|&&order| order < self.order);
        let Some(nearest) = before.clone().max() else {
            return false;
        };
        let has_later = self.orders.iter().any(|&order| order > self.order);
        self.has_compound && (has_later || before.into_iter().any(|order| order < nearest))
    }

    fn write_references(&self, bits: &mut BitWriter) {
        bits.put(u64::from(self.primary), 3);
        bits.put(u64::from(self.refresh), 8);
        // no short form
        bits.flag(false);
        for slot in self.slots {
            bits.put(u64::from(slot), 3);
        }
        let (another_size, eighths, filter_by_block, other_motion) = (false, false, true, false);
        bits.flag(another_size);
        bits.flag(eighths);
        bits.flag(filter_by_block);
        bits.flag(other_motion);
    }

    fn write_tiles(&self, bits: &mut BitWriter) {
        let columns = self.stream.width.div_ceil(1 << SB_LOG2);
        let rows = self.stream.height.div_ceil(1 << SB_LOG2);
        let is_uniform = true;
        bits.flag(is_uniform);
        let most_columns = tile_log2(1, columns.min(MAX_TILES));
        if tile_log2(MAX_TILE_WIDTH_SB, columns) < most_columns {
            bits.flag(false);
        }
        if tile_log2(1, rows.min(MAX_TILES)) > 0 {
            bits.flag(false);
        }
    }

    fn write_filters(&self, bits: &mut BitWriter) {
        let levels = self.deblocking;
        for level in levels.luma {
            bits.put(u64::from(level), 6);
        }
        if !levels.is_off() {
            bits.put(u64::from(levels.u), 6);
            bits.put(u64::from(levels.v), 6);
        }
        // no sharpness
        bits.put(0, 3);
        let by_reference = false;
        bits.flag(by_reference);
        let cdef = self.cdef;
        bits.put(u64::from(cdef.damping - 3), 2);
        bits.put(u64::from(cdef.bits), 2);
        for index in 0..1 << cdef.bits {
            let strength = cdef.presets.get(index).unwrap_or(&cdef.presets[0]);
            bits.put(u64::from(strength.luma.0), 4);
            bits.put(u64::from(strength.luma.1), 2);
            bits.put(u64::from(strength.chroma.0), 4);
            bits.put(u64::from(strength.chroma.1), 2);
        }
    }

    /// The picture with its coded tile.
    pub fn obu(&self, tile: &[u8]) -> Vec<u8> {
        let mut bits = BitWriter::default();
        let is_repeated = false;
        bits.flag(is_repeated);
        bits.put(if self.is_key { FRAME_TYPE_KEY } else { FRAME_TYPE_INTER }, 2);
        bits.flag(self.is_shown);
        if !self.is_shown {
            let can_be_shown = true;
            bits.flag(can_be_shown);
        }
        if !self.is_key {
            let is_resilient = false;
            bits.flag(is_resilient);
        }
        let (keeps_probabilities, has_own_size) = (false, false);
        bits.flag(keeps_probabilities);
        bits.flag(self.has_palettes);
        bits.flag(has_own_size);
        bits.put(u64::from(self.order % (1 << ORDER_BITS)), ORDER_BITS);
        if self.is_key {
            let has_render_size = false;
            bits.flag(has_render_size);
            if self.has_palettes {
                let copies_blocks = false;
                bits.flag(copies_blocks);
            }
        } else {
            self.write_references(&mut bits);
        }
        let keeps_old_probabilities = false;
        bits.flag(keeps_old_probabilities);
        self.write_tiles(&mut bits);
        bits.put(u64::from(self.quantizer), 8);
        // other steps for the first coefficient and for chroma, matrices, segments
        bits.put(0, 5);
        if self.quantizer > 0 {
            let steps_by_block = false;
            bits.flag(steps_by_block);
        }
        self.write_filters(&mut bits);
        let transforms_by_block = true;
        bits.flag(transforms_by_block);
        if !self.is_key {
            bits.flag(self.has_compound);
            if self.asks_for_skip_mode() {
                bits.flag(false);
            }
        }
        let fewer_transforms = false;
        bits.flag(fewer_transforms);
        if !self.is_key {
            // no global motion
            bits.put(0, REFS_PER_FRAME as u32);
        }
        bits.align();
        let mut payload = bits.bytes;
        payload.extend_from_slice(tile);
        obu(OBU_FRAME, &payload)
    }
}

pub const PRIMARY_NONE: u8 = PRIMARY_REF_NONE as u8;

/// Shows a picture that was sent before.
pub fn show(slot: u8) -> Vec<u8> {
    let mut bits = BitWriter::default();
    bits.flag(true);
    bits.put(u64::from(slot), 3);
    bits.trailing_bits();
    obu(OBU_FRAME_HEADER, &bits.bytes)
}
