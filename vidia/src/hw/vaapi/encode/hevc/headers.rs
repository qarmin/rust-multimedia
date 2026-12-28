//! Parameter sets and headers of slices of HEVC (7.3.2 and 7.3.6), and the `hvcC` record.

use crate::{
    encoders::common::{EncoderConfig, Look},
    hw::{
        encoder::Planned,
        packets,
        units::{BitWriter, unit},
        vaapi::encode::write_colors,
    },
};

pub(super) const CHROMA_420: u32 = 1;
pub(super) const UNIT_TRAILING: u8 = 1;
/// A key picture that others may precede on the screen, which none does here.
pub(super) const UNIT_KEY: u8 = 19;
const UNIT_VIDEO_SET: u8 = 32;
const UNIT_SEQUENCE_SET: u8 = 33;
const UNIT_PICTURE_SET: u8 = 34;

const ORDER_BITS: u32 = 8;
const NEUTRAL_QP: i32 = 26;
const PROFILE_MAIN: u8 = 1;
const PROFILE_MAIN_10: u8 = 2;
/// Offsets of the edges of the picture count pairs of samples.
const CROP_UNIT: u32 = 2;

/// `general_level_idc`, samples of luma a second and of a picture (tables A.8 and A.9).
const LEVELS: [(u8, u64, u64); 11] = [
    (90, 16_588_800, 552_960),
    (93, 33_177_600, 983_040),
    (120, 66_846_720, 2_228_224),
    (123, 133_693_440, 2_228_224),
    (150, 267_386_880, 8_912_896),
    (153, 534_773_760, 8_912_896),
    (156, 1_069_547_520, 8_912_896),
    (180, 1_069_547_520, 35_651_584),
    (183, 2_139_095_040, 35_651_584),
    (186, 4_278_190_080, 35_651_584),
    (186, u64::MAX, u64::MAX),
];

/// `slice_type`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum SliceKind {
    /// With the same picture in both lists, for hardware that has no other prediction.
    Bidirectional = 0,
    Forward = 1,
    Intra = 2,
}

/// What the encoder uses, set by its driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Tools {
    pub(super) log2_tree: u32,
    pub(super) log2_smallest_coding: u32,
    pub(super) log2_largest_transform: u32,
    pub(super) log2_smallest_transform: u32,
    pub(super) depth_inter: u32,
    pub(super) depth_intra: u32,
    pub(super) has_asymmetric_partitions: bool,
    pub(super) has_sao: bool,
    pub(super) has_temporal_vectors: bool,
    pub(super) has_strong_smoothing: bool,
    pub(super) hides_signs: bool,
    pub(super) is_intra_constrained: bool,
    pub(super) skips_transforms: bool,
    pub(super) has_qp_deltas: bool,
}

impl Tools {
    /// The conditions of 7.4.3.2.1.
    pub(super) fn are_consistent(&self) -> bool {
        const LOG2_TREES: std::ops::RangeInclusive<u32> = 4..=6;
        const LOG2_LARGEST_TRANSFORM: u32 = 5;
        let most_depth = self.log2_tree.saturating_sub(self.log2_smallest_transform);
        LOG2_TREES.contains(&self.log2_tree)
            && self.log2_smallest_coding <= self.log2_tree
            && self.log2_smallest_transform < self.log2_smallest_coding
            && self.log2_smallest_transform <= self.log2_largest_transform
            && self.log2_largest_transform <= self.log2_tree.min(LOG2_LARGEST_TRANSFORM)
            && self.depth_inter.max(self.depth_intra) <= most_depth
    }
}

/// Everything that the headers of a stream say.
#[derive(Debug, Clone)]
pub(super) struct Stream {
    /// What is shown.
    size: (u32, u32),
    pub(super) coded_size: (u32, u32),
    pub(super) bit_depth: u8,
    pub(super) level: u8,
    pub(super) tools: Tools,
    needs_both_lists: bool,
}

/// Header of a unit in the only layer.
const fn unit_header(kind: u8) -> [u8; 2] {
    [kind << 1, 1]
}

fn level_of(samples: u64, config: &EncoderConfig) -> u8 {
    let duration = config.frame_duration;
    let a_second = (samples * u64::from(duration.denominator)).div_ceil(u64::from(duration.numerator.max(1)));
    let fits = |&&(_, speed, size): &&(u8, u64, u64)| a_second <= speed && samples <= size;
    LEVELS.iter().find(fits).map_or(u8::MAX, |&(level, ..)| level)
}

impl Stream {
    /// `alignment` is the size of the blocks that make up the coded picture.
    pub(super) fn new(config: &EncoderConfig, tools: Tools, alignment: u32, needs_both_lists: bool) -> Self {
        let coded_size = (
            config.width.next_multiple_of(alignment),
            config.height.next_multiple_of(alignment),
        );
        Self {
            size: (config.width, config.height),
            coded_size,
            bit_depth: config.bit_depth,
            level: level_of(u64::from(coded_size.0) * u64::from(coded_size.1), config),
            tools,
            needs_both_lists,
        }
    }

    pub(super) const fn profile(&self) -> u8 {
        if self.bit_depth > 8 {
            PROFILE_MAIN_10
        } else {
            PROFILE_MAIN
        }
    }

    pub(super) const fn kind(&self, picture: &Planned) -> SliceKind {
        if picture.is_key() {
            SliceKind::Intra
        } else if self.needs_both_lists {
            SliceKind::Bidirectional
        } else {
            SliceKind::Forward
        }
    }

    /// Coding tree units in a picture.
    pub(super) const fn trees(&self) -> u32 {
        let tree = 1 << self.tools.log2_tree;
        self.coded_size.0.div_ceil(tree) * self.coded_size.1.div_ceil(tree)
    }

    /// `profile_tier_level()` with one layer, which is whole bytes that `hvcC` repeats.
    fn profile_and_level(&self) -> [u8; 12] {
        const FLAG_OF_PROFILE_0: u32 = 1 << 31;
        const PROGRESSIVE_FRAMES_ONLY: u8 = 0b1001_0000;
        // every decoder of Main 10 can decode Main too
        let compatible = (PROFILE_MAIN..=PROFILE_MAIN_10)
            .filter(|&profile| profile >= self.profile())
            .fold(0, |flags, profile| flags | (FLAG_OF_PROFILE_0 >> profile));
        let [a, b, c, d] = u32::to_be_bytes(compatible);
        [
            self.profile(),
            a,
            b,
            c,
            d,
            PROGRESSIVE_FRAMES_ONLY,
            0,
            0,
            0,
            0,
            0,
            self.level,
        ]
    }

    /// The parameter sets of the video, of the sequence and of the pictures, as units without start codes.
    pub(super) fn sets(&self, look: Look) -> [Vec<u8>; 3] {
        [self.video_set(), self.sequence_set(look), self.picture_set()]
    }

    /// 7.3.2.1
    fn video_set(&self) -> Vec<u8> {
        let mut bits = BitWriter::default();
        bits.put(0_u32, 4);
        // the base layer is in the stream; one layer, one of time
        bits.put(0b11_u32, 2);
        bits.put(0_u32, 6);
        bits.put(0_u32, 3);
        bits.flag(true);
        bits.put(0xFFFF_u32, 16);
        self.put_profile(&mut bits);
        put_buffering(&mut bits);
        bits.put(0_u32, 6);
        bits.ue(0);
        // timing, extension
        bits.put(0_u32, 2);
        unit(&unit_header(UNIT_VIDEO_SET), &bits.finish())
    }

    fn put_profile(&self, bits: &mut BitWriter) {
        for byte in self.profile_and_level() {
            bits.put(byte, 8);
        }
    }

    /// 7.3.2.2
    fn sequence_set(&self, look: Look) -> Vec<u8> {
        let tools = &self.tools;
        let mut bits = BitWriter::default();
        bits.put(0_u32, 4);
        bits.put(0_u32, 3);
        bits.flag(true);
        self.put_profile(&mut bits);
        bits.ue(0);
        bits.ue(CHROMA_420);
        let (width, height) = self.coded_size;
        bits.ue(width);
        bits.ue(height);
        let (right, bottom) = (width - self.size.0, height - self.size.1);
        let is_cropped = right > 0 || bottom > 0;
        bits.flag(is_cropped);
        if is_cropped {
            bits.ue(0);
            bits.ue(right / CROP_UNIT);
            bits.ue(0);
            bits.ue(bottom / CROP_UNIT);
        }
        let more_bits = u32::from(self.bit_depth) - 8;
        bits.ue(more_bits);
        bits.ue(more_bits);
        bits.ue(ORDER_BITS - 4);
        put_buffering(&mut bits);
        bits.ue(tools.log2_smallest_coding - 3);
        bits.ue(tools.log2_tree - tools.log2_smallest_coding);
        bits.ue(tools.log2_smallest_transform - 2);
        bits.ue(tools.log2_largest_transform - tools.log2_smallest_transform);
        bits.ue(tools.depth_inter);
        bits.ue(tools.depth_intra);
        // matrices
        bits.flag(false);
        bits.flag(tools.has_asymmetric_partitions);
        bits.flag(tools.has_sao);
        // uncompressed blocks, sets of references, references for a long time
        bits.flag(false);
        bits.ue(0);
        bits.flag(false);
        bits.flag(tools.has_temporal_vectors);
        bits.flag(tools.has_strong_smoothing);
        bits.flag(true);
        // aspect ratio and overscan
        bits.put(0_u32, 2);
        write_colors(&mut bits, look);
        // place of chroma, neutral chroma, fields, facts of each frame, window, timing, limits
        bits.put(0_u32, 7);
        // extension
        bits.flag(false);
        unit(&unit_header(UNIT_SEQUENCE_SET), &bits.finish())
    }

    /// 7.3.2.3
    fn picture_set(&self) -> Vec<u8> {
        let tools = &self.tools;
        let mut bits = BitWriter::default();
        bits.ue(0);
        bits.ue(0);
        // dependent slices, pictures that are not shown, more bits in the slices
        bits.put(0_u32, 5);
        bits.flag(tools.hides_signs);
        // tables of CABAC told in the slices, one reference in both lists
        bits.flag(false);
        bits.ue(0);
        bits.ue(0);
        // the quantiser begins with 26
        bits.se(0);
        bits.flag(tools.is_intra_constrained);
        bits.flag(tools.skips_transforms);
        bits.flag(tools.has_qp_deltas);
        if tools.has_qp_deltas {
            bits.ue(0);
        }
        // chroma has no offsets
        bits.se(0);
        bits.se(0);
        // offsets in the slices, weights in both kinds, lossless blocks, tiles, wavefronts, filter across slices,
        // settings of the filter, matrices, order of lists
        bits.put(0_u32, 10);
        bits.ue(0);
        // extensions of the slices and of this set
        bits.put(0_u32, 2);
        unit(&unit_header(UNIT_PICTURE_SET), &bits.finish())
    }

    /// `slice_segment_header()`, 7.3.6.1. It ends with its alignment, which no driver adds.
    pub(super) fn slice_header(&self, kind: SliceKind, picture: &Planned) -> Vec<u8> {
        let tools = &self.tools;
        let is_key = kind == SliceKind::Intra;
        let mut bits = BitWriter::default();
        // the first slice, and those before a key picture are shown
        bits.flag(true);
        if is_key {
            bits.flag(false);
        }
        bits.ue(0);
        bits.ue(u32::from(kind as u8));
        if !is_key {
            bits.put(picture.since_key % (1 << ORDER_BITS), ORDER_BITS);
            // its own set of references: the picture before
            bits.flag(false);
            bits.ue(1);
            bits.ue(0);
            bits.ue(0);
            bits.flag(true);
            if tools.has_temporal_vectors {
                bits.flag(true);
            }
        }
        if tools.has_sao {
            bits.put(0b11_u32, 2);
        }
        if !is_key {
            // as many references as the set of the pictures says
            bits.flag(false);
            if kind == SliceKind::Bidirectional {
                // differences of vectors are told for the second list too
                bits.flag(false);
                if tools.has_temporal_vectors {
                    bits.flag(true);
                }
            }
            // five candidates for merging
            bits.ue(0);
        }
        bits.se(i32::from(picture.qp) - NEUTRAL_QP);
        let kind = if is_key { UNIT_KEY } else { UNIT_TRAILING };
        unit(&unit_header(kind), &bits.finish())
    }

    pub(super) fn record(&self, look: Look) -> Vec<u8> {
        let [video, sequence, picture] = self.sets(look);
        packets::hevc_record(&self.profile_and_level(), self.bit_depth, [&video, &sequence, &picture])
    }
}

/// Decoders keep one picture besides the current one, and none has to wait for a later one.
fn put_buffering(bits: &mut BitWriter) {
    bits.flag(true);
    bits.ue(1);
    bits.ue(0);
    bits.ue(0);
}
