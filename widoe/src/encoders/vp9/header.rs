//! The uncompressed and the compressed header, VP9 bitstream specification, sections 6.2 and 6.3.

use std::ops::Range;

use crate::encoders::{
    common::bool_coder::BoolEncoder,
    vp9::{
        bits::BitWriter,
        motion::HIGH_PRECISION,
        probabilities::{Probabilities, write_updates},
        symbols::Counts,
        types::RefKind,
    },
};

const FRAME_MARKER: u32 = 2;
/// The two bits of the profile, the lower one first: 8 bits, or 10 and 12.
const PROFILE_0: u32 = 0b00;
const PROFILE_2: u32 = 0b01;
const SYNC_CODE: u32 = 0x49_83_42;
const COLOR_SPACE_BT601: u32 = 1;
const COLOR_SPACE_BT709: u32 = 2;
const COLOR_SPACE_BT2020: u32 = 5;
const MIN_TILE_SUPERBLOCKS: usize = 4;
const MAX_TILE_SUPERBLOCKS: usize = 64;
const SUPERBLOCK_SAMPLES: usize = 64;
const TRANSFORM_MODE_SELECT: u32 = 3;
const REFERENCE_SLOTS: u32 = 8;
const FRAME_SIZE_BITS: u32 = 16;
const SEGMENTATION_OFF: bool = false;

/// What differs between the frames of this encoder; everything else is fixed.
pub struct FrameHeader {
    pub key: bool,
    /// Samples of 10 bits instead of 8.
    pub is_deep: bool,
    pub width: usize,
    pub height: usize,
    pub quantizer_index: u8,
    pub filter_level: u8,
    pub color_codes: [u8; 3],
    pub full_range: bool,
    pub compressed_size: usize,
    pub is_shown: bool,
    /// The slots of the stored frames that this frame is predicted from, by `RefKind`, and those that it replaces, one bit each.
    pub reference_slots: [u8; 3],
    pub refreshed: u8,
    /// Whether the last of the references is shown later than this frame.
    pub has_later: bool,
    /// Which of the kept probabilities are used and replaced.
    pub context: u8,
}

/// The narrowest tiles that are allowed, in superblocks, so that there are as many as possible to work on at once.
fn tile_columns_log2(width: usize) -> [usize; 2] {
    let superblocks = width.div_ceil(SUPERBLOCK_SAMPLES);
    let least = (0..6)
        .find(|&log2| MAX_TILE_SUPERBLOCKS << log2 >= superblocks)
        .unwrap_or(6);
    let most = (1..usize::BITS as usize)
        .find(|&log2| superblocks >> log2 < MIN_TILE_SUPERBLOCKS)
        .map_or(0, |log2| log2 - 1);
    [least, most]
}

/// The columns of every tile in 8x8 units.
pub fn tiles(width: usize) -> Vec<Range<usize>> {
    let columns = width.div_ceil(8);
    let superblocks = width.div_ceil(SUPERBLOCK_SAMPLES);
    let [_, log2] = tile_columns_log2(width);
    let start = |tile: usize| ((tile * superblocks) >> log2) * SUPERBLOCK_SAMPLES / 8;
    (0..1 << log2)
        .map(|tile| start(tile)..start(tile + 1).min(columns))
        .collect()
}

const fn profile(is_deep: bool) -> u32 {
    if is_deep { PROFILE_2 } else { PROFILE_0 }
}

pub fn write_uncompressed(header: &FrameHeader) -> Vec<u8> {
    let mut bits = BitWriter::default();
    bits.put(FRAME_MARKER, 2);
    bits.put(profile(header.is_deep), 2);
    bits.flag(false); // not an existing frame
    bits.flag(!header.key);
    bits.flag(header.is_shown);
    bits.flag(false); // not error resilient: probabilities and vectors of the frame before are used
    if !header.key {
        if !header.is_shown {
            bits.flag(false); // blocks may be predicted from other frames
        }
        bits.put(0, 2); // keeps the probabilities of the frame before
    }
    if header.key {
        bits.put(SYNC_CODE, 24);
        if header.is_deep {
            bits.flag(false); // 10 bits, not 12
        }
        bits.put(
            match header.color_codes {
                [.., 1] => COLOR_SPACE_BT709,
                [.., 9] => COLOR_SPACE_BT2020,
                _ => COLOR_SPACE_BT601,
            },
            3,
        );
        bits.flag(header.full_range);
        bits.put((header.width - 1) as u32, FRAME_SIZE_BITS);
        bits.put((header.height - 1) as u32, FRAME_SIZE_BITS);
        bits.flag(false); // render size is the frame size
    } else {
        bits.put(header.refreshed.into(), REFERENCE_SLOTS);
        for (kind, slot) in RefKind::ALL.into_iter().zip(header.reference_slots) {
            bits.put(slot.into(), 3);
            bits.flag(header.has_later && kind == RefKind::Later);
        }
        bits.flag(true); // the size of the first reference
        bits.flag(false); // render size
        bits.flag(HIGH_PRECISION);
        bits.flag(true); // every block has its interpolation filter
    }
    bits.flag(true); // the probabilities are kept
    bits.flag(false); // and adapted to the counted symbols
    bits.put(header.context.into(), 2);
    bits.put(u32::from(header.filter_level), 6);
    bits.put(0, 3); // sharpness
    bits.flag(false); // no deltas of the filter level
    bits.put(u32::from(header.quantizer_index), 8);
    for _ in 0..3 {
        bits.flag(false); // no delta of the quantizer
    }
    bits.flag(SEGMENTATION_OFF);
    let [least, most] = tile_columns_log2(header.width);
    for _ in least..most {
        bits.flag(true); // as many tile columns as there may be
    }
    bits.flag(false); // one tile row
    bits.put(header.compressed_size as u32, 16);
    bits.into_bytes()
}

/// The header that shows a stored frame and nothing else.
pub fn show(slot: u8, is_deep: bool) -> Vec<u8> {
    let mut bits = BitWriter::default();
    bits.put(FRAME_MARKER, 2);
    bits.put(profile(is_deep), 2);
    bits.flag(true);
    bits.put(slot.into(), 3);
    bits.into_bytes()
}

const SUPERFRAME_MARKER: u8 = 0b110 << 5;

/// Frames that go out together, with an index of their sizes behind them (annex B).
pub fn superframe(frames: Vec<Vec<u8>>) -> Vec<u8> {
    let sizes: Vec<u32> = frames.iter().map(|frame| frame.len() as u32).collect();
    let mut data = frames.into_iter().flatten().collect::<Vec<u8>>();
    if sizes.len() > 1 {
        let largest = sizes.iter().max().map_or(0, |size| size.max(&1).ilog2() / 8);
        let marker = SUPERFRAME_MARKER | (largest as u8) << 3 | (sizes.len() - 1) as u8;
        data.push(marker);
        for size in sizes {
            data.extend_from_slice(&size.to_le_bytes()[..=largest as usize]);
        }
        data.push(marker);
    }
    data
}

/// The compressed header, which moves the probabilities to those for the symbols of the frame.
pub fn write_compressed(probabilities: &mut Probabilities, counts: &Counts, key: bool, has_pairs: bool) -> Vec<u8> {
    let mut bits = BoolEncoder::with_marker();
    bits.literal(TRANSFORM_MODE_SELECT, 2);
    bits.flag(true); // by block
    write_updates(&mut bits, probabilities, counts, key, has_pairs);
    bits.finish()
}
