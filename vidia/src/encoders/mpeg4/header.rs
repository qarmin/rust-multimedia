//! The headers of ISO/IEC 14496-2, section 6.2: sequence, object, layer and picture.

use crate::encoders::common::{
    allowed_in_mpeg,
    blocks::{BitWriter, Kind},
};

const VISUAL_OBJECT_SEQUENCE: u8 = 0xB0;
const VISUAL_OBJECT: u8 = 0xB5;
const VIDEO_OBJECT: u8 = 0x00;
const VIDEO_OBJECT_LAYER: u8 = 0x20;
const VOP: u8 = 0xB6;
/// A level with the largest number of macroblocks and of macroblocks in a second.
type Level = (u32, u32, u64);
/// Simple Profile at the levels 3, 5 and 6.
const LEVELS: [Level; 3] = [(0x03, 396, 11_880), (0x05, 1620, 40_500), (0x06, 3600, 108_000)];
/// Advanced Simple Profile, which has pictures predicted from both sides, at the levels 3 to 5.
const ADVANCED_LEVELS: [Level; 3] = [(0xF3, 396, 11_880), (0xF4, 792, 23_760), (0xF5, 1620, 48_600)];
const MACROBLOCK: u32 = 16;
const VIDEO_OBJECT_TYPE_SIMPLE: u32 = 1;
const VIDEO_OBJECT_TYPE_ADVANCED: u32 = 17;
const VISUAL_OBJECT_TYPE_VIDEO: u32 = 1;
const UNSPECIFIED_FORMAT: u32 = 5;
const ASPECT_SQUARE: u32 = 1;
const SHAPE_RECTANGULAR: u32 = 0;
const QUANTIZER_BITS: u32 = 5;
pub const MAX_RESOLUTION: u32 = 65_535;
const RANGE_BITS: u32 = 3;
const INTRA_PICTURE: u32 = 0;
const PREDICTED_PICTURE: u32 = 1;
const BIDIRECTIONAL_PICTURE: u32 = 2;
/// The version of the syntax that has the Advanced Simple Profile.
const ADVANCED_VERSION: u32 = 5;
const HIGHEST_PRIORITY: u32 = 1;
const CHROMA_420: u32 = 1;
const INTRA_DC_THRESHOLD_ALL_CODED: u32 = 0;
const INTRA_DC_THRESHOLD_BITS: u32 = 3;

#[derive(Clone, Copy)]
pub struct Layer {
    pub width: u32,
    pub height: u32,
    /// Ticks in a second; a frame lasts `increment` of them.
    pub resolution: u32,
    pub increment: u32,
    /// Whether pictures come in another order than they are shown.
    pub reorder: bool,
}

/// Bits that a time below one second needs.
pub fn time_bits(resolution: u32) -> u32 {
    (resolution - 1).checked_ilog2().map_or(1, |bits| bits + 1)
}

/// The lowest level that holds the pictures, or the highest one.
fn level(layer: Layer) -> u32 {
    let macroblocks = layer.width.div_ceil(MACROBLOCK) * layer.height.div_ceil(MACROBLOCK);
    let in_a_second = u64::from(macroblocks) * u64::from(layer.resolution) / u64::from(layer.increment);
    let levels = if layer.reorder { ADVANCED_LEVELS } else { LEVELS };
    levels
        .iter()
        .find(|&&(_, most, most_in_a_second)| macroblocks <= most && in_a_second <= most_in_a_second)
        .unwrap_or(&levels[levels.len() - 1])
        .0
}

/// Everything before the first picture: the sequence, the object and the layer.
pub fn stream_header(layer: Layer, full_range: bool, color_codes: [u8; 3]) -> Vec<u8> {
    let mut out = BitWriter::default();
    out.start_code(VISUAL_OBJECT_SEQUENCE);
    out.put(level(layer), 8);
    out.start_code(VISUAL_OBJECT);
    out.flag(false);
    out.put(VISUAL_OBJECT_TYPE_VIDEO, 4);
    out.flag(true);
    out.put(UNSPECIFIED_FORMAT, 3);
    out.flag(full_range);
    out.flag(true);
    for code in allowed_in_mpeg(color_codes) {
        out.put(u32::from(code), 8);
    }
    out.stuff();
    out.start_code(VIDEO_OBJECT);
    out.start_code(VIDEO_OBJECT_LAYER);
    out.flag(false);
    out.put(
        if layer.reorder {
            VIDEO_OBJECT_TYPE_ADVANCED
        } else {
            VIDEO_OBJECT_TYPE_SIMPLE
        },
        8,
    );
    out.flag(layer.reorder);
    if layer.reorder {
        out.put(ADVANCED_VERSION, 4);
        out.put(HIGHEST_PRIORITY, 3);
    }
    out.put(ASPECT_SQUARE, 4);
    out.flag(layer.reorder);
    if layer.reorder {
        out.put(CHROMA_420, 2);
        out.flag(false); // low delay
        out.flag(false); // parameters of the buffer
    }
    out.put(SHAPE_RECTANGULAR, 2);
    out.flag(true);
    out.put(layer.resolution, 16);
    out.flag(true);
    // the length of a picture has no room for a second or more
    let is_fixed_rate = layer.increment < layer.resolution;
    out.flag(is_fixed_rate);
    if is_fixed_rate {
        out.put(layer.increment, time_bits(layer.resolution));
    }
    out.flag(true);
    out.put(layer.width, 13);
    out.flag(true);
    out.put(layer.height, 13);
    out.flag(true);
    out.flag(false); // interlaced
    out.flag(true); // overlapped motion compensation off
    out.put(0, if layer.reorder { 2 } else { 1 }); // sprites
    out.flag(false); // more than 8 bits
    out.flag(false); // quantization method of H.263
    if layer.reorder {
        out.flag(false); // quarter samples
    }
    out.flag(true); // no estimation of complexity
    out.flag(true); // no resynchronization markers
    out.flag(false); // data partitioning
    if layer.reorder {
        out.flag(false); // choice of the reference by messages
        out.flag(false); // reduced resolution
    }
    out.flag(false); // scalability
    out.stuff();
    out.into_bytes()
}

pub struct PictureHeader<'a> {
    /// In the order of showing.
    pub number: i64,
    pub kind: Kind<'a>,
    pub round_down: bool,
    pub quantizer: u32,
    pub ranges: [u32; 2],
}

impl PictureHeader<'_> {
    pub fn write(&self, out: &mut BitWriter, layer: Layer) {
        let (kind, before, directions) = match self.kind {
            Kind::Key => (INTRA_PICTURE, (self.number - 1).max(0), 0),
            Kind::Predicted(before) => (PREDICTED_PICTURE, before.number, 1),
            Kind::Between([before, _]) => (BIDIRECTIONAL_PICTURE, before.number, 2),
        };
        let resolution = u64::from(layer.resolution);
        let ticks = |number: i64| number as u64 * u64::from(layer.increment);
        out.start_code(VOP);
        out.put(kind, 2);
        // whole seconds since the last picture before that others are predicted from
        for _ in ticks(before) / resolution..ticks(self.number) / resolution {
            out.flag(true);
        }
        out.flag(false);
        out.flag(true);
        out.put((ticks(self.number) % resolution) as u32, time_bits(layer.resolution));
        out.flag(true);
        out.flag(true); // coded
        if matches!(self.kind, Kind::Predicted(_)) {
            out.flag(self.round_down);
        }
        out.put(INTRA_DC_THRESHOLD_ALL_CODED, INTRA_DC_THRESHOLD_BITS);
        out.put(self.quantizer, QUANTIZER_BITS);
        for &range in &self.ranges[..directions] {
            out.put(range, RANGE_BITS);
        }
    }
}
