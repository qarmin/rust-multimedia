//! Parameter sets (7.3.2 of ITU-T H.264), their container record and the slice header (7.3.3).

use super::{
    bits::{BitWriter, write_nal},
    group::{DELAY, Role},
    picture::MB,
    weights::{Weights, write_weights},
};
use crate::encoders::common::{EncoderConfig, Look};

const CHROMA_FORMAT_420: u32 = 1;
const NAL_SLICE: u8 = 1;
const NAL_IDR_SLICE: u8 = 5;
const NAL_SPS: u8 = 7;
const NAL_PPS: u8 = 8;
const REFERENCE_IDC: u8 = 3;
const NO_REFERENCE_IDC: u8 = 0;
const PROFILE_BASELINE: u8 = 66;
const PROFILE_HIGH: u8 = 100;
const CONSTRAINT_SET_0_AND_1: u8 = 0xC0;
const NO_CONSTRAINTS: u8 = 0;
pub(super) const FRAME_NUM_BITS: u32 = 8;
pub(super) const FRAME_NUM_MASK: u32 = (1 << FRAME_NUM_BITS) - 1;
const LIST_BACKWARDS: u32 = 0;
const LIST_END: u32 = 3;
/// Bits of the position of a picture; it counts fields, so by two.
const ORDER_BITS: u32 = 8;
const POSITIONS_PER_PICTURE: i64 = 2;
const ORDER_TOLD: u32 = 0;
const ORDER_OF_CODING: u32 = 2;
/// Pictures that a P picture is predicted from.
pub(super) const MAX_REFERENCES: usize = 3;
/// Pictures that a decoder keeps, one more when some are coded before others that come first.
pub(super) const fn kept_pictures(reorder: bool) -> usize {
    MAX_REFERENCES + reorder as usize
}
const LONGEST_VECTOR_BITS: u32 = 11;
const VIDEO_FORMAT_UNSPECIFIED: u32 = 5;
/// Code points of ITU-T H.273, the same in tables E-3 to E-5.
/// The aspect ratio has two numbers of its own (table E-1).
const OWN_ASPECT: u32 = 255;
const SLICE_TYPE_P: u32 = 5;
const SLICE_TYPE_B: u32 = 6;
const SLICE_TYPE_I: u32 = 7;
const NEUTRAL_QP: i32 = 26;
pub(super) const CABAC_INIT_IDC: u32 = 0;
const DEBLOCKING_ON: u32 = 0;
const CROP_UNIT: u32 = 2;
/// Macroblocks per picture that a level allows, with its `level_idc`.
const LEVELS: [(usize, u8); 5] = [(1620, 30), (8192, 40), (22080, 50), (36864, 51), (139264, 62)];
const AVCC_VERSION: u8 = 1;
const AVCC_LENGTH_SIZE_RESERVED: u8 = 0xFF;
const AVCC_SPS_COUNT_RESERVED: u8 = 0xE0;
/// The length in front of a unit that `write_nal` puts there.
const UNIT_LENGTH: usize = 4;

fn level_of(mbs: usize) -> u8 {
    LEVELS
        .iter()
        .find(|&&(limit, _)| mbs <= limit)
        .map_or(LEVELS[LEVELS.len() - 1].1, |&(_, level)| level)
}

fn unit(reference_idc: u8, unit_type: u8, rbsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    write_nal(&mut out, reference_idc, unit_type, rbsp);
    out
}

/// The largest numbers that parameter sets of sequences and of pictures may have (7.4.2.1.1 and 7.4.2.2).
pub const LAST_SEQUENCE_SET: u32 = 31;
pub const LAST_PICTURE_SET: u32 = 255;

/// Numbers of the parameter sets. Two streams in one track need different ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SetNumbers {
    pub sequence: u32,
    pub picture: u32,
}

/// The parameter sets, each as a unit without its length.
pub(super) struct ParameterSets {
    sequence: Vec<u8>,
    picture: Vec<u8>,
}

impl ParameterSets {
    pub(super) fn new(
        config: &EncoderConfig,
        mb_width: usize,
        mb_height: usize,
        look: Look,
        numbers: SetNumbers,
    ) -> Self {
        Self {
            sequence: unit(
                REFERENCE_IDC,
                NAL_SPS,
                &Self::sequence(config, mb_width, mb_height, look, numbers.sequence),
            )
            .split_off(UNIT_LENGTH),
            picture: unit(REFERENCE_IDC, NAL_PPS, &Self::picture(!config.for_old_players, numbers))
                .split_off(UNIT_LENGTH),
        }
    }

    fn sequence(config: &EncoderConfig, mb_width: usize, mb_height: usize, look: Look, number: u32) -> Vec<u8> {
        let mut bits = BitWriter::default();
        let (profile, constraints) = if config.for_old_players {
            (PROFILE_BASELINE, CONSTRAINT_SET_0_AND_1)
        } else {
            (PROFILE_HIGH, NO_CONSTRAINTS)
        };
        bits.put(u32::from(profile), 8);
        bits.put(u32::from(constraints), 8);
        bits.put(u32::from(level_of(mb_width * mb_height)), 8);
        bits.ue(number);
        if !config.for_old_players {
            bits.ue(CHROMA_FORMAT_420);
            bits.ue(0);
            bits.ue(0);
            bits.flag(false);
            bits.flag(false);
        }
        bits.ue(FRAME_NUM_BITS - 4);
        if config.reorders() {
            bits.ue(ORDER_TOLD);
            bits.ue(ORDER_BITS - 4);
        } else {
            bits.ue(ORDER_OF_CODING);
        }
        bits.ue(kept_pictures(config.reorders()) as u32);
        bits.flag(false);
        bits.ue(mb_width as u32 - 1);
        bits.ue(mb_height as u32 - 1);
        bits.flag(true);
        bits.flag(true);
        let crop_right = (mb_width * MB) as u32 - config.width;
        let crop_bottom = (mb_height * MB) as u32 - config.height;
        let cropped = crop_right > 0 || crop_bottom > 0;
        bits.flag(cropped);
        if cropped {
            bits.ue(0);
            bits.ue(crop_right / CROP_UNIT);
            bits.ue(0);
            bits.ue(crop_bottom / CROP_UNIT);
        }
        bits.flag(true);
        Self::usability(&mut bits, config.reorders(), look);
        bits.finish()
    }

    /// What is told of the use of the video (Annex E): its colours and how many pictures a decoder has to keep back.
    fn usability(bits: &mut BitWriter, reorder: bool, look: Look) {
        bits.flag(look.pixel_aspect.is_some());
        if let Some((width, height)) = look.pixel_aspect {
            bits.put(OWN_ASPECT, 8);
            bits.put(u32::from(width), 16);
            bits.put(u32::from(height), 16);
        }
        // overscan
        bits.flag(false);
        let tells_signal = look.full_range || look.color_codes.is_some();
        bits.flag(tells_signal);
        if tells_signal {
            bits.put(VIDEO_FORMAT_UNSPECIFIED, 3);
            bits.flag(look.full_range);
            bits.flag(look.color_codes.is_some());
            for code in look.color_codes.into_iter().flatten() {
                bits.put(u32::from(code), 8);
            }
        }
        // place of chroma, timing, both models of the buffer, structure of pictures
        bits.put(0, 5);
        let delay = look.kept_back.max(if reorder { DELAY as u32 } else { 0 });
        bits.flag(delay > 0);
        if delay > 0 {
            bits.flag(true);
            bits.ue(0);
            bits.ue(0);
            bits.ue(LONGEST_VECTOR_BITS);
            bits.ue(LONGEST_VECTOR_BITS);
            bits.ue(delay);
            bits.ue(delay.max(kept_pictures(reorder) as u32));
        }
    }

    fn picture(cabac: bool, numbers: SetNumbers) -> Vec<u8> {
        let mut bits = BitWriter::default();
        bits.ue(numbers.picture);
        bits.ue(numbers.sequence);
        bits.flag(cabac);
        bits.flag(false);
        bits.ue(0);
        bits.ue(0);
        bits.ue(0);
        // the Main and the High profile have weights
        bits.flag(cabac);
        bits.put(0, 2);
        bits.se(0);
        bits.se(0);
        bits.se(0);
        bits.flag(true);
        bits.flag(false);
        bits.flag(false);
        if cabac {
            bits.flag(true);
            bits.flag(false);
            bits.se(0);
        }
        bits.finish()
    }

    /// The `avcC` record of containers.
    pub(super) fn avc_configuration(&self) -> Vec<u8> {
        let mut out = vec![
            AVCC_VERSION,
            self.sequence[1],
            self.sequence[2],
            self.sequence[3],
            AVCC_LENGTH_SIZE_RESERVED,
        ];
        for (count, set) in [(AVCC_SPS_COUNT_RESERVED | 1, &self.sequence), (1, &self.picture)] {
            out.push(count);
            out.extend_from_slice(&(set.len() as u16).to_be_bytes());
            out.extend_from_slice(set);
        }
        out
    }
}

pub(super) struct SliceHeader {
    /// Number of the parameter set.
    pub(super) set: u32,
    pub(super) role: Role,
    pub(super) frame_num: u32,
    pub(super) idr_id: u32,
    /// Pictures since the key picture as they are shown, when the stream tells it.
    pub(super) position: Option<i64>,
    /// Pictures in both lists.
    pub(super) references: [usize; 2],
    /// Number of every picture of the first list when it is in another order than a decoder expects.
    pub(super) order: Option<Vec<u32>>,
    /// By picture of the first list.
    pub(super) weights: Vec<Option<Weights>>,
    pub(super) qp: i32,
    pub(super) cabac: bool,
    pub(super) filter_offset_div2: i32,
}

impl SliceHeader {
    fn write(&self) -> BitWriter {
        let mut bits = BitWriter::default();
        bits.ue(0);
        let key = self.role == Role::Key;
        bits.ue(match self.role {
            Role::Key => SLICE_TYPE_I,
            Role::Forward => SLICE_TYPE_P,
            Role::Middle | Role::Leaf => SLICE_TYPE_B,
        });
        bits.ue(self.set);
        bits.put(self.frame_num, FRAME_NUM_BITS);
        if key {
            bits.ue(self.idr_id);
        }
        if let Some(position) = self.position {
            let modulus = 1 << ORDER_BITS;
            bits.put(
                (position * POSITIONS_PER_PICTURE).rem_euclid(modulus) as u32,
                ORDER_BITS,
            );
        }
        if !key {
            self.write_lists(&mut bits);
        }
        if self.role == Role::Forward && self.cabac {
            write_weights(&mut bits, &self.weights);
        }
        if self.role.is_reference() {
            bits.flag(false);
        }
        if key {
            bits.flag(false);
        } else if self.cabac {
            bits.ue(CABAC_INIT_IDC);
        }
        bits.se(self.qp - NEUTRAL_QP);
        bits.ue(DEBLOCKING_ON);
        bits.se(self.filter_offset_div2);
        bits.se(self.filter_offset_div2);
        if self.cabac {
            bits.align_with_ones();
        }
        bits
    }

    fn write_lists(&self, bits: &mut BitWriter) {
        let between = self.role.is_between();
        if between {
            // vectors of skipped macroblocks come from their neighbours in the picture
            bits.flag(true);
        }
        let counts = &self.references[..if between { 2 } else { 1 }];
        let other_count = counts.iter().any(|&count| count != 1);
        bits.flag(other_count);
        if other_count {
            for &count in counts {
                bits.ue(count as u32 - 1);
            }
        }
        bits.flag(self.order.is_some());
        if let Some(order) = &self.order {
            let mut before = self.frame_num;
            for &number in order {
                let back = before.wrapping_sub(number) & FRAME_NUM_MASK;
                bits.ue(LIST_BACKWARDS);
                // zero stands for a whole turn
                bits.ue(back.wrapping_sub(1) & FRAME_NUM_MASK);
                before = number;
            }
            bits.ue(LIST_END);
        }
        if between {
            bits.flag(false);
        }
    }

    /// The whole unit of the slice, with its length in front.
    pub(super) fn with_data(&self, data: &BitWriter) -> Vec<u8> {
        let mut bits = self.write();
        bits.append(data);
        let rbsp = if self.cabac {
            bits.finish_stopped()
        } else {
            bits.finish()
        };
        let idc = if self.role.is_reference() {
            REFERENCE_IDC
        } else {
            NO_REFERENCE_IDC
        };
        unit(
            idc,
            if self.role == Role::Key {
                NAL_IDR_SLICE
            } else {
                NAL_SLICE
            },
            &rbsp,
        )
    }
}
