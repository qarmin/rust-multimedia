//! The sequence header and the frame header (sections 5.5 and 5.9 of the specification), and the `av1C` record.

use crate::{
    encoders::common::{EncoderConfig, Look},
    hw::{encoder::Planned, packets, units::BitWriter},
};

const OBU_SEQUENCE_HEADER: u8 = 1;
const OBU_FRAME_HEADER: u8 = 3;
const HAS_SIZE: u8 = 1 << 1;
const FRAME_KEY: u32 = 0;
const FRAME_INTER: u32 = 1;
const SUPERBLOCK: u32 = 64;
const MOST_TILES: u32 = 64;
const REFERENCES: u32 = 7;
/// `PRIMARY_REF_NONE`
pub(super) const NO_PRIMARY: u8 = 7;
pub(super) const ORDER_BITS: u32 = 7;

/// `seq_level_idx`, samples that are shown a second (section A.3). All of them allow the largest picture that is encoded,
/// but for the first two.
const LEVELS: [(u8, u64); 6] = [
    (8, 70_778_880),
    (9, 141_557_760),
    (12, 267_386_880),
    (13, 534_773_760),
    (14, 1_069_547_520),
    (17, u64::MAX),
];
const MOST_SAMPLES_BELOW_5: u64 = 2_359_296;
const FIRST_LEVEL_FROM_5: u8 = 12;

pub(super) const fn order_hint(since_key: u32) -> u32 {
    since_key % (1 << ORDER_BITS)
}

/// Strengths that grow with the step of the quantiser, as nobody can look at the result before the header is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Filters {
    /// Along the edges of blocks, for luma and chroma.
    pub(super) level: u8,
    pub(super) damping_minus_3: u8,
    /// Both of the filter for directions.
    primary: u8,
    secondary: u8,
}

impl Filters {
    pub(super) fn of(quantizer: u8, is_key: bool) -> Self {
        const STEP_PER_LEVEL: u16 = 16;
        const STEP_PER_PRIMARY: u16 = 100;
        const STEP_PER_SECONDARY: u16 = 150;
        let step = crate::decoders::av1::step_of_ac(quantizer);
        // what is predicted was filtered before
        let level = step / if is_key { STEP_PER_LEVEL } else { STEP_PER_LEVEL * 2 };
        Self {
            level: level.min(63) as u8,
            damping_minus_3: quantizer >> 6,
            primary: (step / STEP_PER_PRIMARY).min(6) as u8,
            secondary: (step / STEP_PER_SECONDARY).min(2) as u8,
        }
    }

    /// `cdef_y_strengths` of libva, which has both in one number.
    pub(super) const fn strength(self) -> u8 {
        self.primary << 2 | self.secondary
    }
}

/// Everything that the headers of a stream say.
#[derive(Debug, Clone)]
pub(super) struct Stream {
    pub(super) size: (u32, u32),
    pub(super) level: u8,
    /// The filter of half samples is chosen for each block.
    pub(super) switches_filters: bool,
    /// The size of transforms is chosen for each block.
    pub(super) selects_transforms: bool,
}

fn level_of(config: &EncoderConfig) -> u8 {
    let samples = u64::from(config.width) * u64::from(config.height);
    let duration = config.frame_duration;
    let a_second = (samples * u64::from(duration.denominator)).div_ceil(u64::from(duration.numerator.max(1)));
    let fits = |&&(level, speed): &&(u8, u64)| {
        a_second <= speed && (samples <= MOST_SAMPLES_BELOW_5 || level >= FIRST_LEVEL_FROM_5)
    };
    LEVELS.iter().find(fits).map_or(u8::MAX, |&(level, _)| level)
}

/// A unit with its size.
fn obu(kind: u8, content: &[u8]) -> Vec<u8> {
    let mut unit = vec![kind << 3 | HAS_SIZE];
    let mut size = content.len();
    while size >= 0x80 {
        unit.push(size as u8 | 0x80);
        size >>= 7;
    }
    unit.push(size as u8);
    unit.extend_from_slice(content);
    unit
}

impl Stream {
    pub(super) fn new(config: &EncoderConfig, switches_filters: bool, selects_transforms: bool) -> Self {
        Self {
            size: (config.width, config.height),
            level: level_of(config),
            switches_filters,
            selects_transforms,
        }
    }

    /// Columns and rows of superblocks.
    pub(super) fn superblocks(&self) -> [u32; 2] {
        <[u32; 2]>::from(self.size).map(|side| side.div_ceil(SUPERBLOCK))
    }

    pub(super) fn sequence_header(&self, look: Look) -> Vec<u8> {
        const TOOLS_BEFORE_ORDER: u32 = 8;
        let mut bits = BitWriter::default();
        // profile, still picture, its short header, timing, delays of display, number of operating points and its layers
        bits.put(0_u32, 3);
        bits.put(0_u32, 4);
        bits.put(0_u32, 5);
        bits.put(0_u32, 12);
        bits.put(self.level, 5);
        // the lower tier, which only levels from 4.0 on tell, as all of these are
        bits.flag(false);
        let sides = <[u32; 2]>::from(self.size).map(|side| (side - 1, (side - 1).bit_width()));
        for (_, length) in sides {
            bits.put(length - 1, 4);
        }
        for (side, length) in sides {
            bits.put(side, length);
        }
        // numbers of frames, large superblocks, intra filter and its edges, both kinds of mixing with intra, warping, dual filter
        bits.put(0_u32, TOOLS_BEFORE_ORDER);
        // order hints, without weights by distance and vectors of other frames
        bits.flag(true);
        bits.put(0_u32, 2);
        // no tools for screen content in any frame
        bits.put(0_u32, 2);
        bits.put(ORDER_BITS - 1, 3);
        // superres, directional filter, restoration
        bits.put(0b010_u32, 3);
        // 8 bits, with chroma
        bits.put(0_u32, 2);
        let codes = look.color_codes.filter(|&codes| codes != packets::SRGB);
        bits.flag(codes.is_some());
        for code in codes.into_iter().flatten() {
            bits.put(code, 8);
        }
        bits.flag(look.full_range);
        // place of chroma, steps of its own for each plane, film grain
        bits.put(0_u32, 2);
        bits.put(0_u32, 2);
        obu(OBU_SEQUENCE_HEADER, &bits.finish())
    }

    pub(super) fn frame_header(&self, picture: &Planned, quantizer: u8, filters: Filters) -> Vec<u8> {
        let is_key = picture.is_key();
        let mut bits = BitWriter::default();
        // not one that was sent before
        bits.flag(false);
        bits.put(if is_key { FRAME_KEY } else { FRAME_INTER }, 2);
        bits.flag(true);
        if !is_key {
            // resilient
            bits.flag(false);
        }
        // probabilities that stay as they are, size of its own
        bits.put(0_u32, 2);
        bits.put(order_hint(picture.since_key), ORDER_BITS);
        if is_key {
            // another size on the screen
            bits.flag(false);
        } else {
            self.put_references(&mut bits);
        }
        // the next frame goes on with the probabilities that this one ends with
        bits.flag(false);
        self.put_tiles(&mut bits);
        bits.put(quantizer, 8);
        // other steps for the first coefficient, for chroma twice, matrices, segments
        bits.put(0_u32, 5);
        if quantizer > 0 {
            // steps by block
            bits.flag(false);
        }
        put_filters(&mut bits, filters);
        bits.flag(self.selects_transforms);
        if !is_key {
            // blocks with two references
            bits.flag(false);
        }
        // fewer kinds of transforms
        bits.flag(false);
        if !is_key {
            // no motion of the whole picture
            bits.put(0_u32, REFERENCES);
        }
        obu(OBU_FRAME_HEADER, &bits.finish())
    }

    fn put_references(&self, bits: &mut BitWriter) {
        // probabilities of the first reference
        bits.put(0_u32, 3);
        bits.put(0xFF_u32, 8);
        // the short form, then the first slot for every reference
        bits.flag(false);
        bits.put(0_u32, REFERENCES * 3);
        // another size on the screen, vectors of eighths
        bits.put(0_u32, 2);
        bits.flag(self.switches_filters);
        if !self.switches_filters {
            // eight taps
            bits.put(0_u32, 2);
        }
        // other motion than by vectors
        bits.flag(false);
    }

    /// One tile, though the syntax asks whether there are more.
    fn put_tiles(&self, bits: &mut BitWriter) {
        bits.flag(true);
        for blocks in self.superblocks() {
            if blocks.min(MOST_TILES) > 1 {
                bits.flag(false);
            }
        }
    }

    /// `av1C`; the samples have 8 bits and the tier is the main one.
    pub(super) fn record(&self, look: Look) -> Vec<u8> {
        packets::av1_record(self.level, false, 8, &self.sequence_header(look))
    }
}

fn put_filters(bits: &mut BitWriter, filters: Filters) {
    // edges of columns and rows
    bits.put(filters.level, 6);
    bits.put(filters.level, 6);
    if filters.level > 0 {
        bits.put(filters.level, 6);
        bits.put(filters.level, 6);
    }
    // sharpness, levels by reference
    bits.put(0_u32, 3);
    bits.flag(false);
    bits.put(filters.damping_minus_3, 2);
    // one strength for all blocks, for luma and chroma
    bits.put(0_u32, 2);
    bits.put(filters.strength(), 6);
    bits.put(filters.strength(), 6);
}
